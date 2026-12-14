-- Parse analysis and planning read many catalog fields for every statement:
-- the operator a symbol names and its function, an operator's estimators
-- and whether it can hash or merge, a function's volatility, strictness,
-- cost and row count, the relation and type a name finds on the search
-- path, the operator families an operator belongs to and the operator of a
-- family for a strategy, and the average width ANALYZE stored for a column.
-- Each is changed here, in this session and in another one, between
-- statements that use it; every statement must see the catalog as it is at
-- that moment, the same way whether the planner was asked for the same
-- thing a moment before or not.
--@ config autovacuum = off

CREATE SCHEMA s1;
CREATE TABLE pt (id int PRIMARY KEY, v int, note text);
INSERT INTO pt SELECT g, g % 10, repeat('n', g % 7) FROM generate_series(1, 500) g;
CREATE TABLE qt (id int, w int);
INSERT INTO qt SELECT g, g % 5 FROM generate_series(1, 300) g;
ANALYZE pt;
ANALYZE qt;

-- An operator: made, used, its estimators and join abilities changed, its
-- function replaced in the catalog, then dropped and made again over
-- another function.
CREATE OPERATOR === (LEFTARG = int, RIGHTARG = int, FUNCTION = int4eq);
SELECT 1 === 1 AS a, 1 === 2 AS b;
EXPLAIN SELECT * FROM pt WHERE v === 3;
ALTER OPERATOR === (int, int) SET (RESTRICT = eqsel, JOIN = eqjoinsel);
EXPLAIN SELECT * FROM pt WHERE v === 3;
EXPLAIN SELECT * FROM pt WHERE v === 3;
EXPLAIN (COSTS OFF) SELECT * FROM pt JOIN qt ON pt.v === qt.w;
CREATE OPERATOR CLASS same_int_hash FOR TYPE int USING hash AS
  OPERATOR 1 ===, FUNCTION 1 hashint4(int);
EXPLAIN (COSTS OFF) SELECT * FROM pt JOIN qt ON pt.v === qt.w;
ALTER OPERATOR === (int, int) SET (HASHES);
EXPLAIN (COSTS OFF) SELECT * FROM pt JOIN qt ON pt.v === qt.w;
SELECT count(*) FROM pt JOIN qt ON pt.v === qt.w;
--@ session other
ALTER OPERATOR === (int, int) SET (RESTRICT = scalarltsel);
--@ session main
EXPLAIN SELECT * FROM pt WHERE v === 3;
SELECT 1 === 1 AS a, 1 === 2 AS b;
UPDATE pg_operator SET oprcode = 'int4ne'::regproc
WHERE oprname = '===' AND oprleft = 'int'::regtype AND oprright = 'int'::regtype;
SELECT 1 === 1 AS a, 1 === 2 AS b;
SELECT 1 === 1 AS a, 1 === 2 AS b;
--@ session other
UPDATE pg_operator SET oprcode = 'int4eq'::regproc
WHERE oprname = '===' AND oprleft = 'int'::regtype AND oprright = 'int'::regtype;
--@ session main
SELECT 1 === 1 AS a, 1 === 2 AS b;
SELECT 1 === 1 AS a, 1 === 2 AS b;
DROP OPERATOR CLASS same_int_hash USING hash;
DROP OPERATOR === (int, int);
--@ error 42883
SELECT 1 === 1;
CREATE OPERATOR === (LEFTARG = int, RIGHTARG = int, FUNCTION = int4ne);
SELECT 1 === 1 AS a, 1 === 2 AS b;
--@ session other
DROP OPERATOR === (int, int);
CREATE OPERATOR === (LEFTARG = int, RIGHTARG = int, FUNCTION = int4eq, COMMUTATOR = ===);
--@ session main
SELECT 1 === 1 AS a, 1 === 2 AS b;
EXPLAIN (COSTS OFF) SELECT * FROM pt WHERE 3 === v;

-- A built-in operator's function changes its volatility: the qual is
-- folded or not.
CREATE FUNCTION plus_one(int) RETURNS int AS 'SELECT $1 + 1' LANGUAGE sql;
EXPLAIN (VERBOSE, COSTS OFF) SELECT plus_one(41);
ALTER FUNCTION plus_one(int) IMMUTABLE;
EXPLAIN (VERBOSE, COSTS OFF) SELECT plus_one(41);
--@ session other
ALTER FUNCTION plus_one(int) VOLATILE;
--@ session main
EXPLAIN (VERBOSE, COSTS OFF) SELECT plus_one(41);
EXPLAIN (VERBOSE, COSTS OFF) SELECT * FROM pt WHERE id = plus_one(1);
ALTER FUNCTION plus_one(int) STABLE;
EXPLAIN (VERBOSE, COSTS OFF) SELECT * FROM pt WHERE id = plus_one(1);

-- Strictness: a strict function of NULL is folded to NULL.
CREATE FUNCTION twice(int) RETURNS int AS 'SELECT coalesce($1, 0) * 2' LANGUAGE sql IMMUTABLE;
SELECT twice(NULL) AS t;
EXPLAIN (VERBOSE, COSTS OFF) SELECT twice(NULL::int) FROM pt LIMIT 1;
ALTER FUNCTION twice(int) STRICT;
SELECT twice(NULL) AS t;
EXPLAIN (VERBOSE, COSTS OFF) SELECT twice(NULL::int) FROM pt LIMIT 1;
--@ session other
ALTER FUNCTION twice(int) CALLED ON NULL INPUT;
--@ session main
SELECT twice(NULL) AS t;

-- Cost and rows: the estimates printed follow the function's settings.
CREATE FUNCTION pricey(int) RETURNS bool AS 'BEGIN RETURN $1 > 0; END' LANGUAGE plpgsql STABLE;
CREATE FUNCTION some_rows(int) RETURNS SETOF int AS 'SELECT generate_series(1, $1)' LANGUAGE sql STABLE;
EXPLAIN SELECT * FROM pt WHERE pricey(v);
ALTER FUNCTION pricey(int) COST 5000;
EXPLAIN SELECT * FROM pt WHERE pricey(v);
--@ session other
ALTER FUNCTION pricey(int) COST 2;
--@ session main
EXPLAIN SELECT * FROM pt WHERE pricey(v);
EXPLAIN SELECT * FROM some_rows(3);
ALTER FUNCTION some_rows(int) ROWS 7;
EXPLAIN SELECT * FROM some_rows(3);
EXPLAIN SELECT pt.id, some_rows(2) FROM pt WHERE id < 3;
--@ session other
ALTER FUNCTION some_rows(int) ROWS 70;
--@ session main
EXPLAIN SELECT * FROM some_rows(3);
EXPLAIN SELECT pt.id, some_rows(2) FROM pt WHERE id < 3;

-- Relation names on the search path: a table appears in an earlier schema,
-- is renamed and dropped, here and in another session; a name not found
-- is found once the table exists.
SET search_path = s1, public;
SELECT count(*) FROM pt;
CREATE TABLE s1.pt (id int, label text);
INSERT INTO s1.pt VALUES (1, 'in s1');
SELECT * FROM pt;
ALTER TABLE s1.pt RENAME TO pt_old;
SELECT count(*) FROM pt;
--@ error 42P01
SELECT * FROM nowhere;
--@ session other
CREATE TABLE s1.nowhere (x int);
INSERT INTO s1.nowhere VALUES (42);
ALTER TABLE s1.pt_old RENAME TO pt;
--@ session main
SELECT * FROM nowhere;
SELECT * FROM pt;
--@ session other
DROP TABLE s1.pt;
--@ session main
SELECT count(*) FROM pt;
BEGIN;
CREATE TABLE s1.pt (only_here int);
SELECT * FROM pt;
ROLLBACK;
SELECT count(*) FROM pt;

-- Type names on the search path.
CREATE DOMAIN public.dd AS int;
SELECT pg_typeof(5::dd) AS t, 5::dd + 1 AS v;
CREATE DOMAIN s1.dd AS text;
SELECT pg_typeof(5::dd) AS t, 5::dd || 'x' AS v;
--@ session other
DROP DOMAIN s1.dd;
--@ session main
SELECT pg_typeof(5::dd) AS t;
--@ error 42704
SELECT 'x'::no_such_type;
--@ session other
CREATE TYPE public.no_such_type AS ENUM ('x', 'y');
--@ session main
SELECT 'x'::no_such_type AS e;
RESET search_path;

-- Operator families: an index can serve a qual only while its family has
-- the operator; a partial index serves a qual only while the family has the
-- operator that proves the qual implies the index's predicate; a merge join
-- needs the operator's btree family.
CREATE TABLE ft (k int8, payload text);
INSERT INTO ft SELECT g, 'p' || g FROM generate_series(1, 2000) g;
CREATE OPERATOR FAMILY fam_int8 USING btree;
CREATE OPERATOR CLASS cls_int8 FOR TYPE int8 USING btree FAMILY fam_int8 AS
  OPERATOR 1 <, OPERATOR 2 <=, OPERATOR 3 =, OPERATOR 4 >=, OPERATOR 5 >,
  FUNCTION 1 btint8cmp(int8, int8);
ALTER OPERATOR FAMILY fam_int8 USING btree ADD
  OPERATOR 1 < (int8, int4), OPERATOR 3 = (int8, int4), FUNCTION 1 btint84cmp(int8, int4);
CREATE INDEX ft_k ON ft (k cls_int8);
ANALYZE ft;
SET enable_seqscan = off;
SET enable_bitmapscan = off;
EXPLAIN (COSTS OFF) SELECT * FROM ft WHERE k = 17::int4;
EXPLAIN (COSTS OFF) SELECT * FROM ft WHERE k < 17::int4;
--@ session other
ALTER OPERATOR FAMILY fam_int8 USING btree DROP OPERATOR 1 (int8, int4);
--@ session main
EXPLAIN (COSTS OFF) SELECT * FROM ft WHERE k < 17::int4;
EXPLAIN (COSTS OFF) SELECT * FROM ft WHERE k = 17::int4;
ALTER OPERATOR FAMILY fam_int8 USING btree ADD OPERATOR 1 < (int8, int4);
EXPLAIN (COSTS OFF) SELECT * FROM ft WHERE k < 17::int4;
SELECT count(*) FROM ft WHERE k < 17::int4;
ALTER OPERATOR FAMILY fam_int8 USING btree DROP OPERATOR 3 (int8, int4);
EXPLAIN (COSTS OFF) SELECT * FROM ft WHERE k = 17::int4;
SELECT count(*) FROM ft WHERE k = 17::int4;
DROP INDEX ft_k;
CREATE OPERATOR <<< (LEFTARG = int8, RIGHTARG = int8, FUNCTION = int8lt);
CREATE OPERATOR <<< (LEFTARG = int8, RIGHTARG = int4, FUNCTION = int84lt);
CREATE OPERATOR >>>= (LEFTARG = int8, RIGHTARG = int4, FUNCTION = int84ge);
CREATE OPERATOR FAMILY fam_odd USING btree;
CREATE OPERATOR CLASS cls_odd FOR TYPE int8 USING btree FAMILY fam_odd AS
  OPERATOR 1 <<<, OPERATOR 2 <=, OPERATOR 3 =, OPERATOR 4 >=, OPERATOR 5 >,
  FUNCTION 1 btint8cmp(int8, int8);
ALTER OPERATOR FAMILY fam_odd USING btree ADD
  OPERATOR 1 <<< (int8, int4), OPERATOR 4 >>>= (int8, int4), FUNCTION 1 btint84cmp(int8, int4);
CREATE INDEX ft_part ON ft (k cls_odd) WHERE k <<< 1000::int8;
EXPLAIN (COSTS OFF) SELECT * FROM ft WHERE k <<< 17::int4;
EXPLAIN (COSTS OFF) SELECT * FROM ft WHERE k <<< 17::int4;
--@ session other
ALTER OPERATOR FAMILY fam_odd USING btree DROP OPERATOR 4 (int8, int4);
--@ session main
EXPLAIN (COSTS OFF) SELECT * FROM ft WHERE k <<< 17::int4;
EXPLAIN (COSTS OFF) SELECT * FROM ft WHERE k <<< 17::int4;
ALTER OPERATOR FAMILY fam_odd USING btree ADD OPERATOR 4 >>>= (int8, int4);
EXPLAIN (COSTS OFF) SELECT * FROM ft WHERE k <<< 17::int4;
SELECT count(*) FROM ft WHERE k <<< 17::int4;
RESET enable_seqscan;
RESET enable_bitmapscan;
SET enable_hashjoin = off;
SET enable_nestloop = off;
CREATE TABLE gt (a int, b int);
INSERT INTO gt SELECT g, g FROM generate_series(1, 100) g;
ANALYZE gt;
EXPLAIN (COSTS OFF) SELECT * FROM gt x JOIN gt y ON x.a === y.b;
--@ session other
CREATE OPERATOR CLASS same_int_ops FOR TYPE int USING btree AS
  OPERATOR 1 <, OPERATOR 2 <=, OPERATOR 3 ===, OPERATOR 4 >=, OPERATOR 5 >,
  FUNCTION 1 btint4cmp(int, int);
ALTER OPERATOR === (int, int) SET (MERGES);
--@ session main
EXPLAIN (COSTS OFF) SELECT * FROM gt x JOIN gt y ON x.a === y.b;
SELECT count(*) FROM gt x JOIN gt y ON x.a === y.b;
RESET enable_hashjoin;
RESET enable_nestloop;

-- The width ANALYZE stores for a column is in every estimate.
CREATE TABLE wt (id int, t text);
INSERT INTO wt SELECT g, repeat('a', 3) FROM generate_series(1, 200) g;
EXPLAIN SELECT t FROM wt;
ANALYZE wt;
EXPLAIN SELECT t FROM wt;
UPDATE wt SET t = repeat('b', 300);
EXPLAIN SELECT t FROM wt;
--@ session other
ANALYZE wt;
--@ session main
EXPLAIN SELECT t FROM wt;
EXPLAIN SELECT t FROM wt WHERE id = 5;
BEGIN;
UPDATE wt SET t = 'c';
ANALYZE wt;
EXPLAIN SELECT t FROM wt;
ROLLBACK;
EXPLAIN SELECT t FROM wt;
