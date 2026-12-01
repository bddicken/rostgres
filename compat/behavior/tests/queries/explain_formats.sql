-- EXPLAIN as a feature in itself.
--
-- A small schema gives plans of many shapes; each option of EXPLAIN is then
-- tried alone and in combination, in each of the four formats, and the JSON
-- and XML forms are read back by the server itself.  Utility statements that
-- may be explained are, those that may not are refused, data-modifying
-- statements are run under EXPLAIN ANALYZE in transactions that roll back,
-- and the extensions that add options of their own are loaded.  Then the
-- query identifier, which is a hash of the parse tree and must be the same
-- on both servers, and COPY FREEZE, whose frozen rows are looked at with
-- pageinspect and pg_visibility.
--
-- Only output that is the same on every run is kept.  Plain EXPLAIN always
-- is.  EXPLAIN ANALYZE is run with TIMING OFF and SUMMARY OFF, and with
-- BUFFERS OFF wherever the buffer counts are not known to be stable; the
-- figures that are not (see the notes at each place) are checked only for
-- being there, by functions that run EXPLAIN into a variable and report
-- the keys of the JSON rather than its values.

SET max_parallel_workers_per_gather = 0;

CREATE TABLE dept (id int PRIMARY KEY, name text NOT NULL, region text NOT NULL);
CREATE TABLE emp (
    id int PRIMARY KEY,
    dept_id int NOT NULL REFERENCES dept,
    name text NOT NULL,
    salary int NOT NULL,
    hired date NOT NULL,
    boss int
);
CREATE INDEX emp_dept ON emp (dept_id);
CREATE INDEX emp_salary ON emp (salary);
CREATE INDEX emp_hired ON emp (hired);
INSERT INTO dept SELECT i, 'dept' || i, (ARRAY['north', 'south', 'east'])[1 + i % 3]
FROM generate_series(1, 12) AS i;
INSERT INTO emp
SELECT i, 1 + i % 12, 'e' || i, 30000 + (i * 7919) % 50000, date '2015-01-01' + (i * 37) % 3000,
       CASE WHEN i > 12 THEN 1 + i % 12 END
FROM generate_series(1, 3000) AS i;
VACUUM ANALYZE dept, emp;

------------------------------------------------------------------------------
-- Shapes, with costs.
------------------------------------------------------------------------------

EXPLAIN SELECT * FROM emp WHERE id = 42;
EXPLAIN SELECT id FROM emp WHERE id BETWEEN 10 AND 20;
EXPLAIN SELECT * FROM emp WHERE salary < 31000 OR hired = '2016-01-01';
EXPLAIN SELECT * FROM emp WHERE salary BETWEEN 40000 AND 40500 AND hired < '2016-01-01';
EXPLAIN SELECT * FROM emp WHERE ctid = '(1,1)';
EXPLAIN SELECT id FROM emp WHERE ctid < '(2,0)';
EXPLAIN SELECT d.name, count(*), avg(e.salary) FROM emp e JOIN dept d ON d.id = e.dept_id GROUP BY d.name;
EXPLAIN SELECT e.name, b.name FROM emp e JOIN emp b ON b.id = e.boss WHERE e.salary > 79000;
EXPLAIN SELECT * FROM emp e JOIN dept d ON d.id = e.dept_id ORDER BY e.dept_id, e.id LIMIT 5;
EXPLAIN SELECT * FROM emp e WHERE NOT EXISTS (SELECT 1 FROM emp x WHERE x.boss = e.id);
EXPLAIN SELECT e.id, (SELECT name FROM dept d WHERE d.id = e.dept_id) FROM emp e WHERE e.id < 5;
EXPLAIN SELECT * FROM emp WHERE salary > (SELECT avg(salary) FROM emp) AND id < 100;
EXPLAIN SELECT dept_id, id, salary, rank() OVER (PARTITION BY dept_id ORDER BY salary DESC) FROM emp;
EXPLAIN SELECT dept_id, hired FROM emp ORDER BY dept_id, hired LIMIT 10;
EXPLAIN SELECT region, dept_id, count(*) FROM emp JOIN dept ON dept.id = emp.dept_id
GROUP BY GROUPING SETS ((region), (dept_id), ());
EXPLAIN SELECT dept_id FROM emp INTERSECT SELECT id FROM dept EXCEPT SELECT 3;
EXPLAIN SELECT id FROM dept UNION SELECT dept_id FROM emp WHERE id < 50;
EXPLAIN WITH RECURSIVE chain AS (
    SELECT id, boss, 1 AS depth FROM emp WHERE id = 2999
    UNION ALL
    SELECT e.id, e.boss, c.depth + 1 FROM emp e JOIN chain c ON e.id = c.boss)
SELECT * FROM chain;
EXPLAIN WITH top AS MATERIALIZED (SELECT * FROM emp ORDER BY salary DESC LIMIT 10)
SELECT t1.id, t2.id FROM top t1, top t2 WHERE t1.dept_id = t2.dept_id AND t1.id < t2.id;
EXPLAIN SELECT * FROM generate_series(1, 10) AS g, (VALUES (1, 'a'), (2, 'b')) AS v(n, s) WHERE g = v.n;
EXPLAIN SELECT unnest(ARRAY[1, 2, 3]), generate_series(1, 2);
EXPLAIN SELECT 1 + 1, now() IS NOT NULL;
EXPLAIN SELECT * FROM dept WHERE id = 3 FOR UPDATE;
-- A parallel plan, made cheap enough to be chosen.
SELECT set_config('max_parallel_workers_per_gather', '2', false), set_config('parallel_setup_cost', '0', false),
       set_config('parallel_tuple_cost', '0', false), set_config('min_parallel_table_scan_size', '0', false);
EXPLAIN SELECT dept_id, count(*) FROM emp GROUP BY dept_id;
SELECT set_config('max_parallel_workers_per_gather', '0', false), set_config('parallel_setup_cost', '1000', false),
       set_config('parallel_tuple_cost', '0.1', false), set_config('min_parallel_table_scan_size', '8MB', false);

-- Data-modifying statements.
CREATE TABLE audit (n serial PRIMARY KEY, what text);
CREATE FUNCTION note_change() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO audit (what) VALUES (TG_OP || ' ' || TG_TABLE_NAME);
    RETURN NULL;
END $$;
CREATE TRIGGER dept_note AFTER INSERT OR UPDATE ON dept FOR EACH ROW EXECUTE FUNCTION note_change();
EXPLAIN INSERT INTO dept VALUES (13, 'x', 'west') ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name RETURNING *;
EXPLAIN DELETE FROM emp WHERE id IN (SELECT boss FROM emp WHERE id < 20);
EXPLAIN MERGE INTO dept d USING (VALUES (1, 'one'), (99, 'new')) AS v(id, name) ON d.id = v.id
WHEN MATCHED THEN UPDATE SET name = v.name
WHEN NOT MATCHED THEN INSERT VALUES (v.id, v.name, 'west');

------------------------------------------------------------------------------
-- The options, one by one and together.
------------------------------------------------------------------------------

EXPLAIN (COSTS OFF) SELECT * FROM emp WHERE dept_id = 3 ORDER BY salary;
EXPLAIN (VERBOSE) SELECT e.name, d.name FROM emp e JOIN dept d ON d.id = e.dept_id WHERE e.id < 3;
EXPLAIN (VERBOSE, COSTS OFF) SELECT dept_id, sum(salary) FILTER (WHERE salary > 50000) FROM emp GROUP BY dept_id;
EXPLAIN (ANALYZE, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
SELECT d.name, count(*) FROM emp e JOIN dept d ON d.id = e.dept_id WHERE e.salary > 75000 GROUP BY d.name;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
SELECT * FROM emp WHERE id IN (1, 2, 3, 3000, 4000) ORDER BY hired;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
SELECT e.id, (SELECT count(*) FROM emp x WHERE x.boss = e.id) FROM emp e WHERE e.id <= 3;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
SELECT dept_id, id FROM emp ORDER BY dept_id, id LIMIT 3;
-- Sorts and hashes say how much memory they used; that is the same each run.
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
SELECT name FROM emp ORDER BY name DESC LIMIT 5;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF, VERBOSE)
SELECT e.dept_id, count(*) FROM emp e JOIN dept d ON d.id = e.dept_id GROUP BY e.dept_id;
-- SETTINGS lists the planner settings that differ from their defaults.
SELECT set_config('enable_hashjoin', 'off', false), set_config('work_mem', '1MB', false),
       set_config('random_page_cost', '2', false);
EXPLAIN (COSTS OFF, SETTINGS) SELECT * FROM emp e JOIN dept d ON d.id = e.dept_id;
EXPLAIN (COSTS OFF, SETTINGS, FORMAT JSON) SELECT 1;
RESET ALL;
EXPLAIN (COSTS OFF, SETTINGS) SELECT 1;
SET max_parallel_workers_per_gather = 0;
-- GENERIC_PLAN: a statement with parameters, planned without values.
EXPLAIN (GENERIC_PLAN) SELECT * FROM emp WHERE dept_id = $1 AND salary > $2;
EXPLAIN (GENERIC_PLAN, COSTS OFF) SELECT * FROM emp WHERE id = ANY ($1::int[]);
--@ error 42P02
EXPLAIN SELECT * FROM emp WHERE dept_id = $1;
-- SERIALIZE: what sending the rows would cost, in bytes, text or binary.
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF, SERIALIZE)
SELECT * FROM emp WHERE dept_id = 5;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF, SERIALIZE TEXT)
SELECT id, name, hired FROM emp;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF, SERIALIZE BINARY)
SELECT id, name, hired FROM emp;
-- BUFFERS on a read of tables that are in shared buffers.
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS ON)
SELECT count(*) FROM emp WHERE dept_id = 4;
-- MEMORY: what planning used.
EXPLAIN (MEMORY, COSTS OFF) SELECT * FROM emp WHERE id = 1;
-- WAL, of a write.
BEGIN;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF, WAL)
UPDATE dept SET region = upper(region) WHERE id <= 2;
ROLLBACK;
-- IO, of a read.
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF, IO)
SELECT count(*) FROM emp;
-- SUMMARY without ANALYZE shows planning time only: checked by keys below.

-- The keys of an EXPLAIN in JSON, at any depth, without the values.
CREATE FUNCTION explain_json(opts text, q text) RETURNS jsonb LANGUAGE plpgsql AS $$
DECLARE
    j json;
BEGIN
    EXECUTE format('EXPLAIN (FORMAT JSON, %s) %s', opts, q) INTO j;
    RETURN j::jsonb;
END $$;
CREATE FUNCTION explain_keys(opts text, q text) RETURNS SETOF text LANGUAGE sql AS $$
    SELECT DISTINCT k
    FROM jsonb_path_query(explain_json(opts, q), 'lax $.**') AS v,
         LATERAL jsonb_object_keys(CASE WHEN jsonb_typeof(v) = 'object' THEN v ELSE '{}' END) AS k
    ORDER BY k
$$;
SELECT array_agg(k) FROM explain_keys('SUMMARY', 'SELECT 1') AS k;
SELECT array_agg(k) FROM explain_keys('ANALYZE', 'SELECT count(*) FROM emp') AS k;
SELECT array_agg(k) FROM explain_keys('ANALYZE, BUFFERS, WAL, SERIALIZE, MEMORY, IO, VERBOSE, SETTINGS',
                                      'SELECT * FROM emp WHERE dept_id = 2') AS k;
-- EXPLAIN ANALYZE of an INSERT inserts: these twelve rows stay.
SELECT array_agg(k) FROM explain_keys('ANALYZE, WAL, BUFFERS',
                                      'INSERT INTO audit (what) SELECT name FROM dept') AS k;
SELECT count(*), min(what), max(what) FROM audit;

------------------------------------------------------------------------------
-- The formats.
------------------------------------------------------------------------------

EXPLAIN (FORMAT TEXT) SELECT d.name, count(*) FROM emp e JOIN dept d ON d.id = e.dept_id GROUP BY d.name;
EXPLAIN (FORMAT JSON) SELECT d.name, count(*) FROM emp e JOIN dept d ON d.id = e.dept_id GROUP BY d.name;
EXPLAIN (FORMAT XML) SELECT d.name, count(*) FROM emp e JOIN dept d ON d.id = e.dept_id GROUP BY d.name;
EXPLAIN (FORMAT YAML) SELECT d.name, count(*) FROM emp e JOIN dept d ON d.id = e.dept_id GROUP BY d.name;
EXPLAIN (FORMAT JSON, ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF, VERBOSE)
SELECT id, name FROM dept WHERE region = 'east' ORDER BY id;
EXPLAIN (FORMAT XML, ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF, SERIALIZE)
SELECT id, name FROM dept WHERE region = 'east' ORDER BY id;
EXPLAIN (FORMAT YAML, ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < 4) SELECT sum(n) FROM t;
EXPLAIN (FORMAT JSON, GENERIC_PLAN, COSTS OFF) SELECT * FROM emp WHERE id = $1;
EXPLAIN (FORMAT YAML, VERBOSE, COSTS OFF)
SELECT dept_id, rank() OVER w FROM emp WINDOW w AS (PARTITION BY dept_id ORDER BY salary) LIMIT 1;

-- The server reads its own JSON back: node types and row counts as rows.
SELECT n.ord, n.v->>'Node Type' AS node, n.v->>'Relation Name' AS rel,
       (n.v->>'Actual Rows')::numeric AS rows_, (n.v->>'Actual Loops')::int AS loops
FROM jsonb_path_query(explain_json('ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF',
         'SELECT d.region, count(*) FROM emp e JOIN dept d ON d.id = e.dept_id WHERE e.salary < 35000 GROUP BY d.region'),
         'strict $.**') WITH ORDINALITY AS n(v, ord)
WHERE jsonb_typeof(n.v) = 'object' AND n.v ? 'Node Type'
ORDER BY n.ord;
SELECT jsonb_path_query_array(explain_json('COSTS ON', 'SELECT * FROM emp WHERE id < 10'), '$[0].Plan."Total Cost"') AS cost,
       jsonb_path_query_array(explain_json('COSTS ON', 'SELECT * FROM emp WHERE id < 10'), '$[0].Plan."Plan Rows"') AS est_rows;
-- And its XML, with xpath.
CREATE FUNCTION explain_xml(opts text, q text) RETURNS xml LANGUAGE plpgsql AS $$
DECLARE
    x xml;
BEGIN
    EXECUTE format('EXPLAIN (FORMAT XML, %s) %s', opts, q) INTO x;
    RETURN x;
END $$;
SELECT xpath('//e:Node-Type/text()', x, ARRAY[ARRAY['e', 'http://www.postgresql.org/2009/explain']])::text[] AS nodes,
       xpath('//e:Actual-Rows/text()', x, ARRAY[ARRAY['e', 'http://www.postgresql.org/2009/explain']])::text[] AS rows_,
       xpath('count(//e:Plan)', x, ARRAY[ARRAY['e', 'http://www.postgresql.org/2009/explain']])::text[] AS plan_nodes
FROM explain_xml('ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF',
                 'SELECT * FROM dept WHERE id IN (SELECT dept_id FROM emp WHERE salary > 79900)') AS x;

------------------------------------------------------------------------------
-- Utility statements that can be explained, and those that cannot.
------------------------------------------------------------------------------

EXPLAIN (COSTS OFF) CREATE TABLE rich AS SELECT * FROM emp WHERE salary > 79000;
SELECT to_regclass('rich');
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
CREATE TABLE rich AS SELECT * FROM emp WHERE salary > 79000;
SELECT count(*), min(salary) FROM rich;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
CREATE MATERIALIZED VIEW dept_pay AS SELECT dept_id, sum(salary) AS pay FROM emp GROUP BY dept_id;
EXPLAIN (COSTS OFF) CREATE MATERIALIZED VIEW dept_pay2 AS SELECT 1 WITH NO DATA;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF) REFRESH MATERIALIZED VIEW dept_pay;
SELECT dept_id, pay FROM dept_pay ORDER BY dept_id LIMIT 3;
BEGIN;
EXPLAIN (COSTS OFF) DECLARE c CURSOR FOR SELECT * FROM emp ORDER BY hired;
EXPLAIN DECLARE c2 SCROLL CURSOR FOR SELECT * FROM emp WHERE dept_id = 1;
COMMIT;
PREPARE by_dept(int) AS SELECT count(*) FROM emp WHERE dept_id = $1;
EXPLAIN (COSTS OFF) EXECUTE by_dept(3);
SET plan_cache_mode = force_generic_plan;
EXPLAIN (COSTS OFF) EXECUTE by_dept(3);
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF) EXECUTE by_dept(3);
RESET plan_cache_mode;
--@ error 42601
EXPLAIN CREATE TABLE nope (id int);
--@ error 42601
EXPLAIN VACUUM emp;
--@ error 42601
EXPLAIN EXPLAIN SELECT 1;

------------------------------------------------------------------------------
-- EXPLAIN ANALYZE runs the statement.
------------------------------------------------------------------------------

BEGIN;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
INSERT INTO dept VALUES (13, 'thirteen', 'west'), (1, 'one', 'north')
ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name RETURNING *;
SELECT id, name, region FROM dept WHERE id IN (1, 13) ORDER BY id;
SELECT what, count(*) FROM audit GROUP BY what ORDER BY what;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
DELETE FROM emp WHERE dept_id = 13;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
UPDATE emp SET salary = salary + 1 WHERE id <= 5 RETURNING id, salary;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
MERGE INTO dept d USING (VALUES (2, 'two'), (14, 'fourteen')) AS v(id, name) ON d.id = v.id
WHEN MATCHED THEN UPDATE SET name = v.name
WHEN NOT MATCHED THEN INSERT VALUES (v.id, v.name, 'west');
SELECT id, name FROM dept WHERE id IN (2, 14) ORDER BY id;
ROLLBACK;
-- Nothing of it is left.
SELECT id, name FROM dept WHERE id IN (1, 2, 13, 14) ORDER BY id;
SELECT count(*) FROM audit;
SELECT min(salary), max(salary), sum(salary) FROM emp WHERE id <= 5;
-- A statement that fails under EXPLAIN ANALYZE fails as itself.
--@ error 23503
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
INSERT INTO emp VALUES (9999, 99, 'nobody', 1, '2020-01-01');
--@ error 22012
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
SELECT id / (id - 7) FROM emp WHERE id < 10;
SELECT count(*) FROM emp WHERE id = 9999;

------------------------------------------------------------------------------
-- Rules, views, row security, partitions.
------------------------------------------------------------------------------

CREATE TABLE dept_log (dept_id int, old_name text, new_name text);
CREATE RULE log_rename AS ON UPDATE TO dept WHERE OLD.name <> NEW.name
DO ALSO INSERT INTO dept_log VALUES (OLD.id, OLD.name, NEW.name);
EXPLAIN (COSTS OFF) UPDATE dept SET name = 'renamed' WHERE id = 5;
CREATE VIEW north_emp AS SELECT e.* FROM emp e JOIN dept d ON d.id = e.dept_id WHERE d.region = 'north';
CREATE RULE north_del AS ON DELETE TO north_emp DO INSTEAD DELETE FROM emp WHERE id = OLD.id;
EXPLAIN (COSTS OFF) DELETE FROM north_emp WHERE salary > 79900;
CREATE FUNCTION leaky(int) RETURNS bool LANGUAGE plpgsql COST 0.0000001 AS 'BEGIN RETURN true; END';
CREATE VIEW rich_view AS SELECT * FROM emp WHERE salary > 70000;
CREATE VIEW rich_barrier WITH (security_barrier) AS SELECT * FROM emp WHERE salary > 70000;
EXPLAIN (COSTS OFF) SELECT * FROM rich_view WHERE leaky(id);
EXPLAIN (COSTS OFF) SELECT * FROM rich_barrier WHERE leaky(id);
CREATE ROLE clerk;
GRANT SELECT ON emp, dept TO clerk;
ALTER TABLE emp ENABLE ROW LEVEL SECURITY;
CREATE POLICY own_dept ON emp FOR SELECT TO clerk USING (dept_id = 7);
SET ROLE clerk;
EXPLAIN (COSTS OFF) SELECT id, salary FROM emp WHERE leaky(salary) AND id < 100;
SELECT count(*), min(dept_id), max(dept_id) FROM emp;
RESET ROLE;
CREATE TABLE hist (at date NOT NULL, v int) PARTITION BY RANGE (at);
CREATE TABLE hist_2023 PARTITION OF hist FOR VALUES FROM ('2023-01-01') TO ('2024-01-01');
CREATE TABLE hist_2024 PARTITION OF hist FOR VALUES FROM ('2024-01-01') TO ('2025-01-01');
INSERT INTO hist SELECT date '2023-01-01' + i, i FROM generate_series(0, 730) AS i;
EXPLAIN (COSTS OFF) SELECT * FROM hist WHERE at = '2024-02-02';
EXPLAIN (GENERIC_PLAN, COSTS OFF) SELECT * FROM hist WHERE at = $1;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF, FORMAT JSON)
SELECT * FROM hist WHERE at = (SELECT max(hired) FROM emp) + 3000;

------------------------------------------------------------------------------
-- Options added by loadable modules.
------------------------------------------------------------------------------

--@ error 42601
EXPLAIN (DEBUG) SELECT 1;
LOAD 'pg_overexplain';
EXPLAIN (DEBUG, COSTS OFF) SELECT * FROM emp WHERE id = 1;
EXPLAIN (RANGE_TABLE, COSTS OFF) SELECT d.name FROM dept d JOIN north_emp n ON n.dept_id = d.id;
LOAD 'pg_plan_advice';
EXPLAIN (PLAN_ADVICE, COSTS OFF) SELECT * FROM emp e JOIN dept d ON d.id = e.dept_id WHERE e.salary > 79000;

------------------------------------------------------------------------------
-- The query identifier.
------------------------------------------------------------------------------

-- Not computed by default here (auto, and nothing needs it).
EXPLAIN (VERBOSE, COSTS OFF) SELECT 1;
SET compute_query_id = on;
EXPLAIN (VERBOSE, COSTS OFF) SELECT 1;
EXPLAIN (VERBOSE, COSTS OFF) SELECT 2;
EXPLAIN (VERBOSE, COSTS OFF) SELECT id FROM emp WHERE id = 1;
EXPLAIN (VERBOSE, COSTS OFF) SELECT id FROM emp WHERE id IN (1, 2, 3);
EXPLAIN (VERBOSE, COSTS OFF) SELECT d.name, count(*) FROM emp e JOIN dept d ON d.id = e.dept_id GROUP BY d.name;
EXPLAIN (VERBOSE, COSTS OFF, FORMAT JSON) UPDATE dept SET name = name WHERE id = 1;
SELECT explain_json('VERBOSE', 'SELECT id FROM emp WHERE id = 1')->0->'Query Identifier'
     = explain_json('VERBOSE', 'select ID from EMP where ID = 42')->0->'Query Identifier' AS same_shape,
       explain_json('VERBOSE', 'SELECT id FROM emp WHERE id = 1')->0->'Query Identifier'
     = explain_json('VERBOSE', 'SELECT id FROM emp WHERE id > 1')->0->'Query Identifier' AS same_op;
RESET compute_query_id;

------------------------------------------------------------------------------
-- Options that are not right.
------------------------------------------------------------------------------

--@ error 42601
EXPLAIN (NOPE) SELECT 1;
--@ error 22023
EXPLAIN (FORMAT CSV) SELECT 1;
--@ error 22023
EXPLAIN (SERIALIZE JSON, ANALYZE) SELECT 1;
--@ error 22023
EXPLAIN (WAL) SELECT 1;
--@ error 22023
EXPLAIN (TIMING) SELECT 1;
--@ error 22023
EXPLAIN (SERIALIZE) SELECT 1;
--@ error 22023
EXPLAIN (IO) SELECT 1;
--@ error 22023
EXPLAIN (ANALYZE, GENERIC_PLAN) SELECT 1;
--@ error 42601
EXPLAIN (ANALYZE maybe) SELECT 1;
-- Repeating an option is no error: the last one counts.  Booleans may be
-- spelled several ways, and the old syntax without parentheses still works.
EXPLAIN (COSTS OFF, COSTS ON) SELECT 1;
EXPLAIN (ANALYZE 0, COSTS 'off', VERBOSE false, BUFFERS) SELECT 1;
EXPLAIN VERBOSE SELECT 1 WHERE false;

------------------------------------------------------------------------------
-- COPY FREEZE.
------------------------------------------------------------------------------

CREATE EXTENSION pageinspect;
CREATE EXTENSION pg_visibility;
CREATE TABLE frozen (id int, v text);
-- Not in a transaction that made or emptied the table.
--@ error 55000
COPY frozen FROM STDIN (FREEZE);
1	a
\.
BEGIN;
TRUNCATE frozen;
SAVEPOINT s;
-- Not in a subtransaction other than the one that emptied it.
--@ error 55000
COPY frozen FROM STDIN (FREEZE);
1	a
\.
ROLLBACK;
-- Not on a partitioned table.
--@ error 0A000
COPY hist FROM STDIN (FREEZE);
2024-01-01	1
\.
-- Not with a cursor open.
BEGIN;
TRUNCATE frozen;
DECLARE cur CURSOR FOR SELECT 1;
--@ error 25000
COPY frozen FROM STDIN (FREEZE);
1	a
\.
ROLLBACK;
-- Made in this transaction: allowed.
BEGIN;
CREATE TABLE frozen2 (id int, v text);
COPY frozen2 FROM STDIN (FREEZE);
1	one
2	two
3	three
\.
COMMIT;
BEGIN;
TRUNCATE frozen;
COPY frozen FROM STDIN (FREEZE, FORMAT csv);
10,ten
20,twenty
\.
COMMIT;
-- Frozen rows: committed and frozen from the start, the page all-visible
-- and all-frozen.
SELECT lp, t_xmin, t_xmax, t_ctid, raw_flags, combined_flags
FROM heap_page_items(get_raw_page('frozen2', 0)),
     LATERAL heap_tuple_infomask_flags(t_infomask, t_infomask2)
ORDER BY lp;
SELECT blkno, all_visible, all_frozen, pd_all_visible FROM pg_visibility('frozen2') ORDER BY blkno;
SELECT * FROM pg_check_frozen('frozen2');
SELECT f.id, f.v, f.xmin, i.combined_flags
FROM frozen f
JOIN (SELECT t_ctid, combined_flags FROM heap_page_items(get_raw_page('frozen', 0)),
             LATERAL heap_tuple_infomask_flags(t_infomask, t_infomask2)) AS i ON i.t_ctid = f.ctid
ORDER BY f.id;
-- An ordinary COPY, for comparison.
CREATE TABLE thawed (id int, v text);
COPY thawed FROM STDIN;
1	one
\.
SELECT lp, raw_flags FROM heap_page_items(get_raw_page('thawed', 0)),
     LATERAL heap_tuple_infomask_flags(t_infomask, t_infomask2) ORDER BY lp;
SELECT blkno, all_visible, all_frozen FROM pg_visibility('thawed') ORDER BY blkno;
