-- psql variables where the server is involved: values interpolated into
-- SQL as text, literals and identifiers; \if driven by query results; the
-- variables psql sets from the server's answers (ERROR, SQLSTATE,
-- ROW_COUNT, LAST_ERROR_*, SERVER_VERSION_*, ENCODING, DBNAME, USER) and
-- from its own (SHELL_EXIT_CODE); environment variables passed to programs.

CREATE TABLE note (id int PRIMARY KEY, title text NOT NULL, body text);
INSERT INTO note VALUES
    (1, 'plain', 'nothing special'),
    (2, 'quote''s', 'has a single quote'),
    (3, 'Mixed Case', 'needs an identifier quote'),
    (4, 'semi;colon', NULL);
CREATE TABLE "Odd Table" ("Odd Column" int);
INSERT INTO "Odd Table" VALUES (7), (8);

------------------------------------------------------------------------------
-- Interpolation.
------------------------------------------------------------------------------

--@ psql
\echo '-- as text, as a literal, as an identifier'
\set id 2
\set title 'quote''s'
\set tab 'Odd Table'
\set col 'Odd Column'
SELECT id, title FROM note WHERE id = :id;
SELECT id, title FROM note WHERE title = :'title';
SELECT :"col" FROM :"tab" ORDER BY 1;
\echo '-- a variable holding a whole clause'
\set cond 'id > 2 ORDER BY id DESC'
SELECT id, title FROM note WHERE :cond;
\echo '-- is it set?'
SELECT :{?id} AS id_set, :{?nope} AS nope_set;
\echo '-- an unset variable is left as written, and the server sees it'
\set ON_ERROR_STOP off
SELECT :nope;
SELECT :'nope';
\echo '-- inside quotes and dollar quotes nothing is interpolated'
SELECT ':id' AS a, $$:'title'$$ AS b, E'\\:id' AS c;
\echo '-- literals with backslashes and quotes go through unharmed'
\set tricky 'a\\b''c"d'
SELECT :'tricky' AS lit, length(:'tricky') AS len;
SELECT :'tricky' = E'a\\b''c"d' AS same;
\echo '-- an identifier with a double quote in it'
\set q 'say "hi"'
CREATE TABLE :"q" (v int);
SELECT relname FROM pg_class WHERE relname = :'q';
DROP TABLE :"q";
\echo '-- the value of a variable that holds a newline'
\set nl 'line1\nline2'
SELECT :'nl' AS v, position(E'\n' IN :'nl') AS at;
\echo '-- interpolation in backslash command arguments'
\set target 3
SELECT title FROM note WHERE id = $1 \bind :target \g
--@ end psql

------------------------------------------------------------------------------
-- \if driven by query results.
------------------------------------------------------------------------------

--@ psql
SELECT count(*) > 3 AS many, count(*) FILTER (WHERE body IS NULL) = 0 AS all_bodies,
       max(id) AS top FROM note \gset
\if :many
    \echo 'more than three notes'
    SELECT id, title FROM note ORDER BY id LIMIT 1;
\elif :all_bodies
    \echo 'not reached'
\else
    \echo 'not reached either'
\endif
\if :all_bodies
    \echo 'not reached'
    SELECT 1 / 0;
    \set ON_ERROR_STOP off
\elif false
    \echo 'not reached'
\else
    \echo 'some note has no body'
    SELECT id, title FROM note WHERE body IS NULL;
\endif
\echo '-- nested, and a skipped branch does not set variables'
\if :{?many}
    \if :many
        \echo 'top is' :top
    \endif
    \if false
        SELECT 1 AS skipped \gset
    \endif
\endif
\echo skipped=:{?skipped}
\echo '-- the result of a query that fails'
\set ON_ERROR_STOP off
SELECT 1 / 0 AS boom;
\if :ERROR
    \echo 'the last query failed with' :SQLSTATE
\endif
\echo '-- values \\if accepts and refuses'
\if on
    \echo on
\endif
\if 0
\else
    \echo 0 is false
\endif
\if maybe
    \echo 'not reached'
\endif
\echo '-- the server''s answer as the condition, in one step'
SELECT EXISTS (SELECT 1 FROM note WHERE title = 'plain') AS has_plain \gset
\if :has_plain
    UPDATE note SET body = 'updated under \if' WHERE title = 'plain';
\endif
--@ end psql

SELECT id, body FROM note ORDER BY id;

-- An unfinished \if at the end of input is an error.
--@ error
--@ psql
\if true
    \echo 'inside'
    UPDATE note SET body = 'in an unfinished if' WHERE id = 4;
--@ end psql

SELECT id, body FROM note WHERE id = 4;

------------------------------------------------------------------------------
-- What the server fills in.
------------------------------------------------------------------------------

--@ psql
\echo '-- connection and server'
\echo :DBNAME :USER :PORT :ENCODING :SERVER_VERSION_NAME :SERVER_VERSION_NUM
SELECT current_setting('server_version') = :'SERVER_VERSION_NAME' AS name_matches,
       current_setting('server_version_num')::int = :SERVER_VERSION_NUM AS num_matches;
\echo '-- after a success'
SELECT id FROM note ORDER BY id;
\echo error=:ERROR sqlstate=:SQLSTATE rows=:ROW_COUNT last_error=:{?LAST_ERROR_MESSAGE}
UPDATE note SET body = body WHERE id <= 2;
\echo error=:ERROR sqlstate=:SQLSTATE rows=:ROW_COUNT
\set ON_ERROR_STOP off
\echo '-- after errors of several kinds'
INSERT INTO note VALUES (1, 'dup', NULL);
\echo error=:ERROR sqlstate=:SQLSTATE rows=:ROW_COUNT
\echo last: :LAST_ERROR_SQLSTATE :LAST_ERROR_MESSAGE
SELEC 1;
\echo last: :LAST_ERROR_SQLSTATE :LAST_ERROR_MESSAGE
SELECT 'x'::int;
\echo last: :LAST_ERROR_SQLSTATE :LAST_ERROR_MESSAGE
DO $$ BEGIN RAISE EXCEPTION USING ERRCODE = 'P0042', MESSAGE = 'custom'; END $$;
\echo last: :LAST_ERROR_SQLSTATE :LAST_ERROR_MESSAGE
\echo '-- a success keeps LAST_ERROR_* but resets ERROR and SQLSTATE'
SELECT 1 AS ok;
\echo error=:ERROR sqlstate=:SQLSTATE last=:LAST_ERROR_SQLSTATE
\echo '-- ROW_COUNT for several kinds of statement'
CREATE TEMP TABLE rc AS SELECT g FROM generate_series(1, 7) g;
\echo :ROW_COUNT
DELETE FROM rc WHERE g > 5;
\echo :ROW_COUNT
MERGE INTO rc USING (VALUES (1), (9)) v(x) ON rc.g = v.x
WHEN MATCHED THEN UPDATE SET g = g * 10 WHEN NOT MATCHED THEN INSERT VALUES (v.x);
\echo :ROW_COUNT
COPY rc TO STDOUT;
\echo :ROW_COUNT
FETCH ALL FROM no_such_cursor;
\echo :ROW_COUNT :SQLSTATE
\echo '-- the encoding follows SET client_encoding'
SET client_encoding = 'LATIN1';
\echo :ENCODING
RESET client_encoding;
\echo :ENCODING
--@ end psql

------------------------------------------------------------------------------
-- \set, \unset, backquotes and the environment.
------------------------------------------------------------------------------

--@ psql
\echo '-- values made by a shell, used by the server'
\set n `printf 42`
SELECT :n + 1 AS n_plus_one;
\set word `printf 'with space'`
SELECT :'word' AS word, length(:'word') AS len;
\echo '-- the exit code of a backquoted command'
\set ignored `exit 3`
\echo :SHELL_ERROR :SHELL_EXIT_CODE
\set ignored `true`
\echo :SHELL_ERROR :SHELL_EXIT_CODE
\echo '-- \\setenv for a program that \\copy runs'
\setenv NOTE_TITLE 'from the environment'
\copy note (id, title) from program 'printf "5\t%s\n" "$NOTE_TITLE"'
\getenv got NOTE_TITLE
\echo :got
\setenv NOTE_TITLE
\getenv gone NOTE_TITLE
\echo gone=:{?gone}
\echo '-- \\unset, and special variables refusing values'
\set temp 1
\unset temp
\echo temp=:{?temp}
\set ON_ERROR_STOP off
\set FETCH_COUNT many
\set VERBOSITY loud
\set ECHO sometimes
\echo :FETCH_COUNT :VERBOSITY :ECHO
\set 'bad name' 1
--@ end psql

SELECT id, title FROM note ORDER BY id;
