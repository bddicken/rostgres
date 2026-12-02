-- psql over the extended query protocol: \bind (an unnamed statement with
-- parameters), \parse and \bind_named (named statements), \close_prepared,
-- and pipeline mode (\startpipeline, \sendpipeline, \syncpipeline,
-- \flushrequest, \flush, \getresults, \endpipeline) with the variables
-- psql keeps about it.  After each block, ordinary statements look at what
-- it wrote.

CREATE TABLE account (
    id      int PRIMARY KEY,
    owner   text NOT NULL,
    balance numeric(10,2) NOT NULL CHECK (balance >= 0),
    opened  date NOT NULL DEFAULT '2026-01-01'
);
INSERT INTO account SELECT g, 'owner ' || g, g * 100, date '2026-01-01' + g FROM generate_series(1, 10) g;

------------------------------------------------------------------------------
-- \bind: Parse, Bind, Execute of the unnamed statement.
------------------------------------------------------------------------------

--@ psql
\echo '-- parameters of several types, NULL left out'
SELECT $1::int + 1 AS next, $2 AS word, $3::numeric * 2 AS doubled, $4::date + 1 AS day \bind 41 'two words' 1.25 2026-02-28 \g
SELECT id, owner, balance FROM account WHERE id = $1 \bind 3 \g
SELECT id, owner FROM account WHERE owner LIKE $1 ORDER BY id \bind 'owner 1%' \g
\echo '-- writes with parameters'
INSERT INTO account (id, owner, balance) VALUES ($1, $2, $3) RETURNING * \bind 11 eleven 11.5 \g
UPDATE account SET balance = balance + $2 WHERE id = $1 \bind 1 0.99 \g
\echo '-- \\bind with \\gx and \\gset'
SELECT id, owner, balance FROM account WHERE id = $1 \bind 2 \gx
SELECT owner AS who, balance AS amount FROM account WHERE id = $1 \bind 4 \gset
\echo :who :amount
\echo '-- a variable as a parameter'
\set wanted 5
SELECT id, owner FROM account WHERE id = $1 \bind :wanted \g
\echo '-- \\bind without parameters, and COPY through it'
SELECT count(*) FROM account \bind \g
COPY (SELECT id, owner FROM account WHERE id <= 2 ORDER BY id) TO STDOUT \bind \g
--@ end psql

--@ psql
\set ON_ERROR_STOP off
\echo '-- too few, too many, a value that does not parse'
SELECT $1::int AS a, $2::int AS b \bind 1 \g
SELECT $1::int AS a \bind 1 2 \g
SELECT $1::int AS a \bind abc \g
SELECT $1::date AS d \bind 2026-02-30 \g
\echo '-- a parameter whose type nothing settles'
SELECT pg_typeof($1) \bind x \g
\echo '-- constraint violations'
INSERT INTO account (id, owner, balance) VALUES ($1, $2, $3) \bind 1 dup 1 \g
UPDATE account SET balance = $2 WHERE id = $1 \bind 1 -5 \g
\echo '-- several statements cannot be sent this way'
SELECT 1 \; SELECT 2 \bind \g
\echo error=:ERROR sqlstate=:SQLSTATE
--@ end psql

SELECT id, owner, balance, opened FROM account ORDER BY id;

------------------------------------------------------------------------------
-- \parse, \bind_named, \close_prepared: named statements.
------------------------------------------------------------------------------

--@ psql
\echo '-- statements parsed under a name, then run many times'
SELECT id, owner, balance FROM account WHERE id = $1 \parse by_id
UPDATE account SET balance = balance - $2 WHERE id = $1 RETURNING id, balance \parse withdraw
SELECT $1::text || '/' || $2::text AS pair \parse pair
SELECT name, statement, parameter_types, result_types, from_sql
FROM pg_prepared_statements ORDER BY name;
\bind_named by_id 7 \g
\bind_named by_id 8 \gx
\bind_named withdraw 7 50 \g
\bind_named withdraw 7 25.5 \g
\bind_named pair a b \g
\bind_named pair 'with blank' '' \g
\echo '-- a statement made by SQL PREPARE, run by \\bind_named'
PREPARE owner_of(int) AS SELECT owner FROM account WHERE id = $1;
\bind_named owner_of 9 \g
\echo '-- closing them'
\close_prepared by_id
\close_prepared pair
SELECT name FROM pg_prepared_statements ORDER BY name;
--@ end psql

--@ psql
\set ON_ERROR_STOP off
SELECT $1::int * 2 AS doubled \parse dbl
\echo '-- wrong parameter counts and values'
\bind_named dbl \g
\bind_named dbl 1 2 \g
\bind_named dbl x \g
\echo '-- a statement that is not there'
\bind_named nosuch 1 \g
\echo '-- the same name twice'
SELECT 2 \parse dbl
\echo '-- a statement that fails when parsed, one that fails when run'
SELECT no_such_column \parse broken
SELECT 1 / $1::int \parse divide
\bind_named divide 0 \g
\bind_named divide 4 \g
\echo '-- closed twice: closing a name that is not there is no error'
\close_prepared dbl
\close_prepared dbl
\bind_named dbl 1 \g
\echo '-- missing arguments'
\close_prepared
\bind_named
SELECT 1 \parse
\r
SELECT name FROM pg_prepared_statements ORDER BY name;
--@ end psql

------------------------------------------------------------------------------
-- Pipelines.
------------------------------------------------------------------------------

CREATE TABLE event (n int PRIMARY KEY, what text NOT NULL);

--@ psql
\echo '-- statements queued, one sync, results read at the end'
\startpipeline
\echo commands=:PIPELINE_COMMAND_COUNT syncs=:PIPELINE_SYNC_COUNT results=:PIPELINE_RESULT_COUNT
INSERT INTO event VALUES ($1, $2) \bind 1 first \sendpipeline
INSERT INTO event VALUES ($1, $2) RETURNING n \bind 2 second \sendpipeline
SELECT count(*) AS so_far FROM event \bind \sendpipeline
\echo commands=:PIPELINE_COMMAND_COUNT syncs=:PIPELINE_SYNC_COUNT results=:PIPELINE_RESULT_COUNT
\syncpipeline
\echo commands=:PIPELINE_COMMAND_COUNT syncs=:PIPELINE_SYNC_COUNT results=:PIPELINE_RESULT_COUNT
\endpipeline
\echo '-- a statement ending in a semicolon is sent too'
\startpipeline
SELECT 'semicolon' AS how;
SELECT $1 AS how \bind bind \sendpipeline
\endpipeline
\echo '-- results read a few at a time'
\startpipeline
INSERT INTO event VALUES (3, 'third') \bind \sendpipeline
SELECT n, what FROM event ORDER BY n \bind \sendpipeline
SELECT 'after the sync' AS s \bind \sendpipeline
\syncpipeline
\getresults 1
\echo commands=:PIPELINE_COMMAND_COUNT syncs=:PIPELINE_SYNC_COUNT results=:PIPELINE_RESULT_COUNT
\getresults 2
\echo commands=:PIPELINE_COMMAND_COUNT syncs=:PIPELINE_SYNC_COUNT results=:PIPELINE_RESULT_COUNT
\getresults
\endpipeline
\echo '-- a flush request, and results read before any sync'
\startpipeline
SELECT 'flushed' AS f \bind \sendpipeline
\flushrequest
\getresults
SELECT 'synced' AS f \bind \sendpipeline
\syncpipeline
\getresults
\endpipeline
\echo '-- named statements inside a pipeline'
\startpipeline
SELECT n, what FROM event WHERE n = $1 \parse ev
\bind_named ev 1 \sendpipeline
\bind_named ev 3 \sendpipeline
\close_prepared ev
\endpipeline
SELECT count(*) AS left_over FROM pg_prepared_statements;
--@ end psql

SELECT n, what FROM event ORDER BY n;

-- Errors in a pipeline: what follows up to the next sync is skipped.
--@ psql
\set ON_ERROR_STOP off
\echo '-- \\flush: psql 19.0 takes PQflush returning 0 (all sent) for a failure,'
\echo '-- so it fails without a message, and would stop psql under ON_ERROR_STOP'
\startpipeline
SELECT 'before the flush' AS f \bind \sendpipeline
\flush
\echo error=:ERROR
\syncpipeline
\getresults
\endpipeline
\echo '-- an error, the rest of the segment skipped, the next segment runs'
\startpipeline
INSERT INTO event VALUES (10, 'rolled back') \bind \sendpipeline
INSERT INTO event VALUES (1, 'duplicate') \bind \sendpipeline
INSERT INTO event VALUES (11, 'skipped') \bind \sendpipeline
\syncpipeline
INSERT INTO event VALUES (12, 'next segment') \bind \sendpipeline
\endpipeline
\echo error=:ERROR sqlstate=:SQLSTATE
\echo '-- an explicit transaction across syncs'
\startpipeline
BEGIN \bind \sendpipeline
INSERT INTO event VALUES (20, 'in the block') \bind \sendpipeline
\syncpipeline
INSERT INTO event VALUES (1, 'duplicate again') \bind \sendpipeline
\syncpipeline
COMMIT \bind \sendpipeline
\endpipeline
\echo '-- a failure at parse time, inside the pipeline'
\startpipeline
SELECT no_such_column FROM event \bind \sendpipeline
SELECT 'skipped' \bind \sendpipeline
\syncpipeline
SELECT 'runs' AS r \bind \sendpipeline
\endpipeline
--@ end psql

SELECT n, what FROM event ORDER BY n;

-- What psql refuses in a pipeline, and outside one.
--@ psql
\set ON_ERROR_STOP off
\echo '-- outside a pipeline'
\getresults
\syncpipeline
\flushrequest
\endpipeline
SELECT 1 \sendpipeline
\r
\echo '-- inside a pipeline'
\startpipeline
SELECT 'queued' AS q \bind \sendpipeline
SELECT 1 \g
\r
SELECT 1 \gx
\r
SELECT 1 \gset
\r
SELECT 1 \gdesc
\r
SELECT 1 \crosstabview
\r
\getresults 0
\getresults x
\endpipeline
--@ end psql

-- COPY cannot go through a pipeline; psql gives up the connection.
--@ error
--@ psql
\startpipeline
COPY event FROM STDIN \bind \sendpipeline
\endpipeline
SELECT 'never';
--@ end psql

SELECT count(*) FROM event;
