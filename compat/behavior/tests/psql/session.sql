-- psql's connection and what it learns from the server about it: \c to
-- another database and as another user and back, the variables that
-- follow (DBNAME, USER, ENCODING), \encoding and client encodings with
-- non-ASCII data, session settings changed by SET, LISTEN/NOTIFY, and a
-- \c that fails.
--
-- psql prints a notification with the process ID of the backend that sent
-- it.  The notifications are therefore written to a file with \o, and the
-- server reads the file back with the process IDs replaced.

CREATE DATABASE second_db;
CREATE ROLE clerk LOGIN;
CREATE ROLE auditor LOGIN;
CREATE TABLE ledger (id int PRIMARY KEY, who text NOT NULL DEFAULT current_user, item text);
GRANT SELECT, INSERT ON ledger TO clerk;
GRANT SELECT ON ledger TO auditor;

------------------------------------------------------------------------------
-- \c to another database, another user, and back.
------------------------------------------------------------------------------

--@ psql
\echo :DBNAME :USER
\echo '-- another database'
\c second_db
\echo :DBNAME :USER
SELECT current_database(), current_user;
CREATE TABLE only_here (v text);
INSERT INTO only_here VALUES ('in second_db');
\echo '-- another user, same database'
\c - clerk
\echo :DBNAME :USER
SELECT current_database(), current_user, session_user;
\echo '-- both at once, and the connection-string form'
\c postgres clerk
\echo :DBNAME :USER
INSERT INTO ledger (id, item) VALUES (1, 'by clerk');
\c "dbname=postgres user=auditor host=@RUN@"
\echo :DBNAME :USER
SELECT id, who, item FROM ledger ORDER BY id;
\set ON_ERROR_STOP off
INSERT INTO ledger (id, item) VALUES (2, 'by auditor');
\set ON_ERROR_STOP on
\echo '-- back to where the block began'
\c postgres postgres
\echo :DBNAME :USER
SELECT current_database(), current_user;
--@ end psql

SELECT id, who, item FROM ledger ORDER BY id;

--@ session other dbname=second_db
SELECT v FROM only_here;
--@ session main

------------------------------------------------------------------------------
-- Session settings changed by SET, as psql sees them.
------------------------------------------------------------------------------

--@ psql
\echo '-- SET ROLE and SET SESSION AUTHORIZATION change who runs, not USER'
SET ROLE clerk;
SELECT current_user, session_user;
\echo :USER
INSERT INTO ledger (id, item) VALUES (3, 'under SET ROLE clerk');
RESET ROLE;
SET SESSION AUTHORIZATION auditor;
SELECT current_user, session_user;
\echo :USER
RESET SESSION AUTHORIZATION;
\echo '-- settings psql is told about (ParameterStatus) and ones it is not'
SET DateStyle = 'German, DMY';
SELECT date '2026-03-04' AS d, timestamptz '2026-03-04 05:06:07+00' AS ts;
SET TimeZone = 'Asia/Kolkata';
SELECT timestamptz '2026-03-04 05:06:07+00' AS ts;
SET IntervalStyle = 'iso_8601';
SELECT interval '1 day 2 hours' AS i;
SET search_path = pg_catalog;
SELECT current_schemas(true);
\set ON_ERROR_STOP off
SELECT count(*) FROM ledger;
SET search_path = public;
\echo '-- standard_conforming_strings can no longer be turned off'
SET standard_conforming_strings = off;
SELECT 'a\\b' AS s;
\set ON_ERROR_STOP on
RESET ALL;
SELECT 'a\\b' AS s, date '2026-03-04' AS d, interval '1 day 2 hours' AS i;
\echo '-- a SET inside a transaction that rolls back'
BEGIN;
SET LOCAL DateStyle = 'SQL, DMY';
SELECT date '2026-03-04' AS inside;
ROLLBACK;
SELECT date '2026-03-04' AS after;
--@ end psql

------------------------------------------------------------------------------
-- Client encodings.
------------------------------------------------------------------------------

CREATE TABLE word (id int PRIMARY KEY, w text);
INSERT INTO word VALUES (1, 'plain'), (2, 'café'), (3, 'Straße'), (4, '日本語'), (5, '☃');

--@ psql
\set ON_ERROR_STOP off
\echo '-- the encoding psql connected with'
\encoding
\echo :ENCODING
SELECT id, w, length(w) AS chars, octet_length(w) AS bytes FROM word ORDER BY id;
\echo '-- LATIN1: what LATIN1 can hold comes back converted'
\encoding LATIN1
\echo :ENCODING
SELECT id, encode(convert_to(w, 'LATIN1'), 'hex') AS latin1_hex FROM word WHERE id <= 3 ORDER BY id;
SELECT w AS as_sent FROM word WHERE id = 1;
SELECT w FROM word WHERE id = 4;
SELECT w FROM word WHERE id = 5;
\echo '-- input is read as LATIN1 too: bytes typed as UTF8 are two characters each'
SELECT length('café') AS chars_seen, octet_length('café') AS bytes_stored;
\echo '-- SQL_ASCII and EUC_JP, WIN1252, and a bad name'
\encoding SQL_ASCII
SELECT length('café') AS chars_seen;
\encoding EUC_JP
SELECT encode(convert_to(w, 'EUC_JP'), 'hex') AS euc_hex FROM word WHERE id = 4;
SELECT w FROM word WHERE id = 2;
\encoding WIN1252
SELECT w FROM word WHERE id = 5;
\encoding NO_SUCH_ENCODING
\echo :ENCODING
\echo '-- back to UTF8 by SET'
SET client_encoding = 'UTF8';
\echo :ENCODING
SELECT id, w FROM word ORDER BY id;
--@ end psql

-- psql started with another client encoding, given in a connection URI
-- (host and port still come from the runner's options)
--@ psql --dbname=postgresql:///postgres?client_encoding=LATIN1&application_name=latin1_psql
\echo :ENCODING :DBNAME
SELECT current_setting('client_encoding') AS enc, current_setting('application_name') AS app;
SELECT w FROM word WHERE id = 2;
--@ end psql

------------------------------------------------------------------------------
-- LISTEN and NOTIFY.
------------------------------------------------------------------------------

--@ psql
LISTEN orders;
LISTEN audit;
\o '@RUN@/notifications.txt'
\qecho '-- delivered after the statement that sent them'
NOTIFY orders, 'order 1 placed';
SELECT pg_notify('audit', 'checked');
NOTIFY audit;
\qecho '-- in a transaction: delivered at commit, duplicates folded'
BEGIN;
NOTIFY orders, 'twice';
NOTIFY orders, 'twice';
NOTIFY orders, 'once';
SELECT 'still in the transaction' AS t;
COMMIT;
\qecho '-- rolled back: never delivered'
BEGIN;
NOTIFY orders, 'rolled back';
ROLLBACK;
\qecho '-- after UNLISTEN'
UNLISTEN orders;
NOTIFY orders, 'nobody listens';
NOTIFY audit, 'still listening';
UNLISTEN *;
NOTIFY audit, 'nobody now';
\o
\pset format unaligned
\pset tuples_only on
SELECT regexp_replace(pg_read_file('@RUN@/notifications.txt'), 'PID [0-9]+', 'PID <masked>', 'g');
\echo '-- channels a session listens on'
LISTEN later;
SELECT pg_listening_channels();
--@ end psql

-- A notification sent from PL/pgSQL, and one sent before LISTEN.
--@ psql
\pset format unaligned
\pset tuples_only on
NOTIFY cross_session, 'before LISTEN';
LISTEN cross_session;
\o '@RUN@/cross.txt'
SELECT pg_notify('cross_session', 'from my own session');
DO $$ BEGIN PERFORM pg_notify('cross_session', 'from DO'); END $$;
\o
SELECT regexp_replace(pg_read_file('@RUN@/cross.txt'), 'PID [0-9]+', 'PID <masked>', 'g');
--@ end psql

------------------------------------------------------------------------------
-- A \c that fails: in a script, psql gives up.
------------------------------------------------------------------------------

--@ error
--@ psql
\set ON_ERROR_STOP off
SELECT current_database();
\c no_such_database
SELECT 'never reached';
--@ end psql

--@ error
--@ psql
\c postgres no_such_role
SELECT 'never reached';
--@ end psql

SELECT id, who, item FROM ledger ORDER BY id;
