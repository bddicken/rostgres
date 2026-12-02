-- The psql block: the standard psql, pointed at each server.
CREATE TABLE t (k int PRIMARY KEY, v text NOT NULL DEFAULT 'x');
INSERT INTO t SELECT g, 'v' || g FROM generate_series(1, 3) g;
CREATE ROLE alice LOGIN;
GRANT SELECT ON t TO alice;

--@ psql
\d+ t
\dt
SELECT * FROM t ORDER BY k;
\echo :SERVER_VERSION_NUM
SELECT 1 AS one \gset
\echo :one
--@ end psql

--@ psql --tuples-only --no-align
SELECT k, v FROM t ORDER BY k;
\dp t
--@ end psql

-- as another user: the session's identity is psql's
--@ session a user=alice
--@ psql
SELECT current_user;
\set ON_ERROR_STOP off
INSERT INTO t VALUES (9);
SELECT count(*) FROM t;
--@ end psql

--@ error
--@ psql
SELECT 1;
\d nothing_here
SELECT 2;
--@ end psql
--@ session main
SELECT count(*) FROM t;
