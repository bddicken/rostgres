-- psql's input and output files: \o (query results to a file or a pipe),
-- \echo, \qecho and \warn, \w and \i / \ir (a script written by the test
-- and run again, errors in it reported with its name and line), \cd, \!,
-- and the query buffer commands \p and \r.  What lands in a file is read
-- back by the server with pg_read_file.

CREATE TABLE city (id int PRIMARY KEY, name text NOT NULL, pop int, country text);
INSERT INTO city VALUES
    (1, 'Lagos', 15388000, 'NG'), (2, 'Lima', 10883000, 'PE'),
    (3, 'Oslo', 717710, 'NO'), (4, 'Perth', 2192000, 'AU'),
    (5, 'Reykjavík', 139875, 'IS'), (6, 'Zürich', 436332, NULL);

------------------------------------------------------------------------------
-- \o and the three echo commands.
------------------------------------------------------------------------------

--@ psql
\echo '-- \\echo goes to standard output, \\warn to standard error, \\qecho follows \\o'
\echo 'to stdout'
\warn 'to stderr'
\qecho 'qecho without \\o'
\echo -n 'no newline, '
\echo 'then the rest'
\o '@RUN@/out.txt'
\echo 'echo is not redirected'
\qecho '-- a header written by \\qecho'
SELECT id, name, pop FROM city WHERE pop > 1000000 ORDER BY pop DESC;
\qecho -n 'qecho without a newline;'
\qecho ' and the rest'
UPDATE city SET pop = pop + 1 WHERE id = 3;
\set ON_ERROR_STOP off
SELECT 1 / 0;
\set ON_ERROR_STOP on
\pset format csv
SELECT id, name, country FROM city ORDER BY id;
\pset format aligned
\o
\echo 'back on standard output'
SELECT count(*) FROM city;
\echo '-- \\o to a pipe'
\o |sort
SELECT name FROM city ORDER BY id;
\o
\echo '-- \\o appends nothing: a second \\o to the same file starts it again'
\o '@RUN@/again.txt'
SELECT 'first' AS f;
\o '@RUN@/again.txt'
SELECT 'second' AS f;
\o
--@ end psql

SELECT pg_read_file('@RUN@/out.txt');
SELECT pg_read_file('@RUN@/again.txt');
SELECT id, pop FROM city WHERE id = 3;

--@ error
--@ psql
\echo '-- \\o to a file that cannot be made'
\o '@RUN@/no_such_dir/out.txt'
SELECT 'never';
--@ end psql

------------------------------------------------------------------------------
-- A script written by \w and \qecho, then run by \i and \ir.
------------------------------------------------------------------------------

--@ psql
\echo '-- \\p shows the query buffer, \\w writes it, \\r clears it'
SELECT name, country
FROM city
WHERE country IS NOT NULL
ORDER BY id
\p
\w '@RUN@/query.sql'
\r
\p
\echo '-- a script with SQL, a backslash command and a mistake in it'
\o '@RUN@/script.sql'
\qecho 'INSERT INTO city VALUES (7, ''Quito'', 2800000, ''EC'');'
\qecho '\\echo inside script.sql'
\qecho 'SELECT id, name FROM city WHERE id >= 6 ORDER BY id;'
\qecho 'SELECT no_such_column FROM city;'
\qecho 'SELECT ''after the mistake'' AS a;'
\o
\echo '-- a script that includes another by a path relative to itself'
\o '@RUN@/outer.sql'
\qecho '\\echo in outer.sql'
\qecho '\\ir query.sql'
\qecho ';'
\qecho '\\ir no_such_file.sql'
\qecho '\\echo outer.sql goes on'
\o
--@ end psql

SELECT pg_read_file('@RUN@/query.sql');
SELECT pg_read_file('@RUN@/script.sql');
SELECT pg_read_file('@RUN@/outer.sql');

--@ psql
\set ON_ERROR_STOP off
\echo '-- \\i of the script: errors name the file and the line'
\i '@RUN@/script.sql'
\echo '-- \\ir from the top level is relative to the current directory'
\cd '@RUN@'
\ir outer.sql
\echo '-- \\i of a relative path after \\cd'
\i query.sql
;
\echo '-- a file that is not there'
\i '@RUN@/missing.sql'
\echo '-- a query left unfinished at the end of an included file is sent there'
\o '@RUN@/partial.sql'
\qecho 'SELECT count(*) AS cities'
\o
\i '@RUN@/partial.sql'
FROM city;
--@ end psql

-- ON_ERROR_STOP stops inside the included file, and the including one.
--@ error
--@ psql
\i '@RUN@/script.sql'
\echo 'never reached'
--@ end psql

SELECT id, name, pop, country FROM city ORDER BY id;

------------------------------------------------------------------------------
-- The shell: \! and backquotes, for files the server then reads.
------------------------------------------------------------------------------

--@ psql
\echo '-- \\! writes a file the server reads'
\! printf 'from the shell\n' > '@RUN@/shell.txt'
SELECT pg_read_file('@RUN@/shell.txt') AS content;
\echo '-- the exit status of \\!'
\! exit 5
\echo :SHELL_ERROR :SHELL_EXIT_CODE
\! true
\echo :SHELL_ERROR :SHELL_EXIT_CODE
\echo '-- \\copy to a file, \\! to look at it'
\copy (SELECT id, name FROM city WHERE id <= 2 ORDER BY id) to '@RUN@/two.tsv'
\! cat '@RUN@/two.tsv'
--@ end psql

-- \q ends the input early; what follows it is never read.
--@ psql
INSERT INTO city VALUES (8, 'Hobart', 251000, 'AU');
\q
INSERT INTO city VALUES (9, 'never', 0, NULL);
--@ end psql

SELECT id, name FROM city WHERE id >= 8 ORDER BY id;
