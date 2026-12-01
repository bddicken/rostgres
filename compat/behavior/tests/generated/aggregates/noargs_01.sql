-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Aggregates and window functions by the category of the first argument, noargs (1 of 1): 22 statements.
-- From count() to count().
--@ errors unchecked

-- count()
SELECT pg_catalog.count(*) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g);
SELECT pg_catalog.count(*) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) WHERE false;
SELECT pg_catalog.count(*) FILTER (WHERE id % 2 = 0) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g);
SELECT g, pg_catalog.count(*) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) GROUP BY g ORDER BY g;
SELECT pg_catalog.count(*) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) GROUP BY ROLLUP (g) ORDER BY g;
SELECT id, pg_catalog.count(*) OVER () FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) ORDER BY id;
SELECT id, pg_catalog.count(*) OVER (ORDER BY id) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) ORDER BY id;
SELECT id, pg_catalog.count(*) OVER (ORDER BY id ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) ORDER BY id;
SELECT id, pg_catalog.count(*) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) ORDER BY id;
SELECT id, pg_catalog.count(*) OVER (ORDER BY id ROWS BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) ORDER BY id;
SELECT id, pg_catalog.count(*) OVER (ORDER BY id ROWS BETWEEN 2 FOLLOWING AND 3 FOLLOWING) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) ORDER BY id;
SELECT id, pg_catalog.count(*) OVER (ORDER BY id ROWS BETWEEN 2 PRECEDING AND 1 PRECEDING) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) ORDER BY id;
SELECT id, pg_catalog.count(*) OVER (ORDER BY id RANGE BETWEEN 1 PRECEDING AND 1 FOLLOWING) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) ORDER BY id;
SELECT id, pg_catalog.count(*) OVER (ORDER BY id RANGE BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) ORDER BY id;
SELECT id, pg_catalog.count(*) OVER (ORDER BY g GROUPS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) ORDER BY id;
SELECT id, pg_catalog.count(*) OVER (ORDER BY g RANGE BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) ORDER BY id;
SELECT id, pg_catalog.count(*) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING EXCLUDE CURRENT ROW) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) ORDER BY id;
SELECT id, pg_catalog.count(*) OVER (ORDER BY g ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING EXCLUDE GROUP) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) ORDER BY id;
SELECT id, pg_catalog.count(*) OVER (ORDER BY g GROUPS BETWEEN 1 PRECEDING AND 1 FOLLOWING EXCLUDE TIES) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) ORDER BY id;
SELECT id, pg_catalog.count(*) OVER (ORDER BY g RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW EXCLUDE NO OTHERS) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) ORDER BY id;
SELECT id, pg_catalog.count(*) OVER (PARTITION BY g ORDER BY id) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) ORDER BY id;
SELECT id, pg_catalog.count(*) OVER (ORDER BY id DESC ROWS BETWEEN UNBOUNDED PRECEDING AND 1 FOLLOWING) FROM (VALUES (1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2), (7, 2), (8, 2)) AS v(id, g) ORDER BY id;
