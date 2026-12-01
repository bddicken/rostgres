-- The smallest test that touches every feature of the runner.

CREATE TABLE t (id int PRIMARY KEY, name text NOT NULL, score numeric(6,2));

COPY t (id, name, score) FROM STDIN;
1	ann	10.50
2	bob	\N
3	cy; not a statement end	7.25
\.

SELECT * FROM t ORDER BY id;

--@ unordered
SELECT name FROM t;

--@ error 23505
INSERT INTO t VALUES (1, 'dup', 0);

--@ bind 2 'it''s'
UPDATE t SET name = $2 WHERE id = $1 RETURNING *;

--@ binary
SELECT id, score, name FROM t ORDER BY id;

CREATE FUNCTION twice(int) RETURNS int LANGUAGE sql
BEGIN ATOMIC
    SELECT CASE WHEN $1 IS NULL THEN 0 ELSE $1 * 2 END;
END;

SELECT twice(21), $$a;b$$, E'c\';d';

COPY (SELECT id, name FROM t ORDER BY id) TO STDOUT;

-- A second session sees only committed rows.
BEGIN;
DELETE FROM t WHERE id = 3;
--@ session other
SELECT count(*) FROM t;
--@ session main
COMMIT;
--@ session other
SELECT count(*) FROM t;
LISTEN news;
--@ session main
NOTIFY news, 'hello';
--@ session other
SELECT 1;
--@ disconnect other

--@ snapshot

-- Committed rows survive a crash; an open transaction does not.
--@ session main
BEGIN;
INSERT INTO t VALUES (4, 'lost', 1);
-- A commit in another session forces the log to disk up to here.  Without
-- it, whether the open transaction's records survive the crash is a matter
-- of timing, and the next transaction ID after recovery with it.
--@ session other
CREATE TABLE flushed (at_step int);
--@ restart immediate
--@ session main
SELECT * FROM t ORDER BY id;

COPY t TO '@RUN@/t.csv' (FORMAT csv);
SELECT pg_read_file('@RUN@/t.csv');
SHOW unix_socket_directories;

-- A catalog row that holds the cluster's directory: the state probe must
-- see the same thing on both servers all the same.
CREATE EXTENSION file_fdw;
CREATE SERVER files FOREIGN DATA WRAPPER file_fdw;
CREATE FOREIGN TABLE t_file (id int, name text, score numeric)
    SERVER files OPTIONS (filename '@RUN@/t.csv', format 'csv');
SELECT * FROM t_file ORDER BY id;
