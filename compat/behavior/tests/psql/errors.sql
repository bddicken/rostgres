-- Errors, warnings and notices as psql shows them: every field the server
-- sends (severity, SQLSTATE, message, detail, hint, position, internal
-- query and position, context, schema/table/column/datatype/constraint
-- names) under each VERBOSITY and SHOW_CONTEXT setting, and \errverbose.
-- The messages come from nested PL/pgSQL functions (RAISE ... USING), from
-- dynamic SQL that does not parse, and from constraints.
--
-- VERBOSITY verbose and \errverbose print the server's source location
-- (LOCATION: function, file:line), which compat/EXEMPTIONS.md allows to
-- differ; they are used only for messages raised by PL/pgSQL's RAISE.

CREATE TABLE stock (
    sku  text PRIMARY KEY,
    qty  int NOT NULL CONSTRAINT qty_not_negative CHECK (qty >= 0)
);
CREATE DOMAIN even_int AS int CONSTRAINT must_be_even CHECK (VALUE % 2 = 0);
INSERT INTO stock VALUES ('A-1', 5), ('B-2', 0);

CREATE FUNCTION inner_check(n int) RETURNS int LANGUAGE plpgsql AS $$
BEGIN
    IF n < 0 THEN
        RAISE EXCEPTION 'negative quantity: %', n
            USING ERRCODE = 'check_violation',
                  DETAIL = format('The value given was %s.', n),
                  HINT = 'Give a quantity of zero or more.',
                  SCHEMA = 'public', TABLE = 'stock', COLUMN = 'qty',
                  CONSTRAINT = 'qty_not_negative', DATATYPE = 'int4';
    ELSIF n = 0 THEN
        RAISE WARNING 'zero quantity' USING DETAIL = 'Zero is allowed but odd.', HINT = 'Check it.';
    ELSIF n > 100 THEN
        RAISE NOTICE 'large quantity %', n USING DETAIL = 'Over a hundred.';
    END IF;
    RAISE DEBUG 'not shown at the default client_min_messages';
    RETURN n;
END $$;

CREATE FUNCTION middle(n int) RETURNS int LANGUAGE plpgsql AS $$
DECLARE r int;
BEGIN
    r := inner_check(n);
    RETURN r * 2;
END $$;

CREATE FUNCTION outer_fn(n int) RETURNS int LANGUAGE plpgsql AS $$
BEGIN
    RETURN middle(n) + 1;
END $$;

CREATE FUNCTION bad_dynamic() RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    EXECUTE 'SELECT 1 + FROM stock';
END $$;

CREATE FUNCTION trapped(n int) RETURNS text LANGUAGE plpgsql AS $$
DECLARE msg text; det text; st text; ctx text;
BEGIN
    PERFORM outer_fn(n);
    RETURN 'no error';
EXCEPTION WHEN check_violation THEN
    GET STACKED DIAGNOSTICS msg = MESSAGE_TEXT, det = PG_EXCEPTION_DETAIL,
                            st = RETURNED_SQLSTATE, ctx = PG_EXCEPTION_CONTEXT;
    RAISE NOTICE 'caught % (%): %', st, msg, det USING HINT = ctx;
    RETURN 'caught';
END $$;

------------------------------------------------------------------------------
-- VERBOSITY.
------------------------------------------------------------------------------

--@ psql
\set ON_ERROR_STOP off
\echo '-- default'
SELECT outer_fn(-3);
SELECT outer_fn(0);
SELECT outer_fn(500);
SELECT bad_dynamic();
SELECT qty / 0 FROM stock WHERE sku = 'A-1';
INSERT INTO stock VALUES ('A-1', 1);
UPDATE stock SET qty = -1 WHERE sku = 'B-2';
SELECT 3::even_int;
SELECT nosuch FROM stock;
\echo '-- terse'
\set VERBOSITY terse
SELECT outer_fn(-3);
SELECT outer_fn(0);
SELECT bad_dynamic();
INSERT INTO stock VALUES ('A-1', 1);
SELECT nosuch FROM stock;
\echo '-- sqlstate'
\set VERBOSITY sqlstate
SELECT outer_fn(-3);
SELECT outer_fn(0);
INSERT INTO stock VALUES ('A-1', 1);
SELECT nosuch FROM stock;
\echo '-- verbose, for messages raised by RAISE'
\set VERBOSITY verbose
SELECT outer_fn(-3);
SELECT outer_fn(500);
--@ end psql

------------------------------------------------------------------------------
-- SHOW_CONTEXT.
------------------------------------------------------------------------------

--@ psql
\set ON_ERROR_STOP off
\echo '-- never'
\set SHOW_CONTEXT never
SELECT outer_fn(-3);
SELECT outer_fn(0);
SELECT bad_dynamic();
\echo '-- errors (the default): context for errors only'
\set SHOW_CONTEXT errors
SELECT outer_fn(-3);
SELECT outer_fn(0);
SELECT outer_fn(500);
\echo '-- always: context for notices and warnings too'
\set SHOW_CONTEXT always
SELECT outer_fn(0);
SELECT outer_fn(500);
SELECT trapped(-1);
SELECT trapped(1);
\echo '-- always with terse'
\set VERBOSITY terse
SELECT outer_fn(0);
SELECT outer_fn(-1);
--@ end psql

------------------------------------------------------------------------------
-- \errverbose: the last error again, every field.
------------------------------------------------------------------------------

--@ psql
\set ON_ERROR_STOP off
\echo '-- before any error'
\errverbose
\echo '-- after one, raised by RAISE in a nested function'
SELECT outer_fn(-7);
\errverbose
\echo '-- a later success does not clear it'
SELECT 1 AS ok;
\errverbose
\echo '-- in terse mode, \\errverbose still shows it all'
\set VERBOSITY terse
DO $$ BEGIN RAISE EXCEPTION 'from a DO block' USING DETAIL = 'some detail', HINT = 'some hint', ERRCODE = '22023'; END $$;
\errverbose
--@ end psql

------------------------------------------------------------------------------
-- Notices from the server itself, and client_min_messages.
------------------------------------------------------------------------------

--@ psql
\set ON_ERROR_STOP off
\echo '-- notices of DDL'
CREATE TABLE IF NOT EXISTS stock (x int);
DROP TABLE IF EXISTS no_such_table;
CREATE TABLE child (sku text REFERENCES stock ON DELETE CASCADE, n int);
INSERT INTO child VALUES ('A-1', 1);
DROP TABLE stock;
DROP TABLE stock CASCADE;
\echo '-- client_min_messages hides some of them'
SET client_min_messages = warning;
SELECT outer_fn(500);
SELECT outer_fn(0);
SET client_min_messages = debug1;
SELECT inner_check(1);
RESET client_min_messages;
\echo '-- a notice and an error from one statement'
SELECT outer_fn(n) FROM (VALUES (500), (0), (-1)) v(n);
\echo '-- RAISE with every level that reaches the client by default'
DO $$
BEGIN
    RAISE INFO 'info message';
    RAISE NOTICE 'notice message';
    RAISE WARNING 'warning message';
    RAISE LOG 'log message (server log only)';
    RAISE EXCEPTION 'exception message';
END $$;
\echo '-- errors with a position inside a multi-line statement'
SELECT 1,
       2 +,
       3;
SELECT 'one
two' || nope;
--@ end psql

SELECT relname FROM pg_class WHERE relname IN ('stock', 'child') ORDER BY 1;
