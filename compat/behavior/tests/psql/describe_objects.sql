-- psql's describe commands over everything that is not a relation:
-- functions, procedures and aggregates (\df, \da, \sf), types and domains
-- (\dT, \dD), operators, operator classes and families (\do, \dA*),
-- casts, collations and conversions (\dC, \dO, \dc), text search (\dF*),
-- roles and their settings (\du, \dg, \drg, \drds), schemas (\dn),
-- languages (\dL), large objects (\dl), foreign data (\dew, \des, \deu,
-- \det), event triggers (\dy), publications and subscriptions (\dRp,
-- \dRs), extensions (\dx), access methods (\dA), tablespaces (\db),
-- databases (\l), settings (\dconfig), comments (\dd) and default
-- privileges (\ddp).
--
-- An events agency builds its schema with ordinary statements; psql then
-- describes it, one family of commands per block, as superuser and as a
-- role that sees less.  psql's connection is its own, so each block sets
-- the search path it needs.  Relations are described in describe.sql.

SET max_parallel_maintenance_workers = 0;

------------------------------------------------------------------------------
-- 1. Roles, memberships and settings.
------------------------------------------------------------------------------

CREATE ROLE ev_admin NOLOGIN CREATEDB CREATEROLE REPLICATION BYPASSRLS
    CONNECTION LIMIT 3 VALID UNTIL '2031-06-30 12:00:00+00';
CREATE ROLE ev_owner LOGIN CREATEDB;
CREATE ROLE ev_user LOGIN CONNECTION LIMIT 10;
CREATE ROLE ev_guest LOGIN NOINHERIT VALID UNTIL 'infinity';
CREATE ROLE ev_staff NOLOGIN;
CREATE ROLE ev_auditors NOLOGIN;
CREATE ROLE "Ev Mixed" LOGIN;
GRANT ev_staff TO ev_user WITH ADMIN OPTION, INHERIT FALSE, SET TRUE;
GRANT ev_staff TO ev_guest WITH INHERIT TRUE, SET FALSE;
GRANT ev_auditors TO ev_staff;
GRANT ev_auditors TO ev_owner WITH ADMIN TRUE;
GRANT ev_staff TO "Ev Mixed" GRANTED BY ev_user;
GRANT pg_read_all_settings TO ev_auditors;
GRANT pg_monitor TO ev_admin;
COMMENT ON ROLE ev_owner IS 'owns the agency';
COMMENT ON ROLE ev_staff IS 'everyone who works here';

ALTER ROLE ev_user SET work_mem = '8MB';
ALTER ROLE ev_user SET search_path = ev, public;
ALTER ROLE ev_owner IN DATABASE postgres SET commit_siblings = 9;
ALTER ROLE ALL IN DATABASE postgres SET vacuum_cost_page_miss = 3;
ALTER DATABASE postgres SET commit_siblings = 6;
ALTER DATABASE template1 SET random_page_cost = 3;
COMMENT ON DATABASE postgres IS 'where the agency lives';
GRANT CREATE ON DATABASE postgres TO ev_owner;
GRANT TEMPORARY ON DATABASE postgres TO ev_user;

------------------------------------------------------------------------------
-- 2. Schemas, a tablespace, extensions.
------------------------------------------------------------------------------

CREATE SCHEMA ev AUTHORIZATION ev_owner;
CREATE SCHEMA ev_ext;
CREATE SCHEMA ev_empty;
CREATE SCHEMA "Ev Quoted";
COMMENT ON SCHEMA ev IS 'the agency';
COMMENT ON SCHEMA ev_empty IS 'nothing in here';
GRANT USAGE ON SCHEMA ev TO ev_user, ev_staff;
GRANT CREATE ON SCHEMA ev_empty TO ev_staff WITH GRANT OPTION;
REVOKE CREATE ON SCHEMA public FROM ev_guest;
SET search_path = ev, ev_ext, public;

COPY (SELECT 1) TO PROGRAM 'mkdir @RUN@/ts_ev @RUN@/ts_ev2';
CREATE TABLESPACE ev_space OWNER ev_owner LOCATION '@RUN@/ts_ev'
    WITH (seq_page_cost = 0.5, random_page_cost = 1.5);
CREATE TABLESPACE ev_cold LOCATION '@RUN@/ts_ev2';
COMMENT ON TABLESPACE ev_space IS 'fast disks';
GRANT CREATE ON TABLESPACE ev_cold TO ev_staff;

CREATE EXTENSION citext SCHEMA ev_ext;
CREATE EXTENSION hstore SCHEMA ev_ext;
CREATE EXTENSION tsm_system_rows SCHEMA ev_ext;
CREATE EXTENSION postgres_fdw SCHEMA ev_ext;
CREATE EXTENSION file_fdw SCHEMA ev_ext;
COMMENT ON EXTENSION hstore IS 'key-value pairs, commented by us';

------------------------------------------------------------------------------
-- 3. Types and domains.
------------------------------------------------------------------------------

CREATE TYPE ev.venue AS (name text, city text COLLATE "C", seats int);
COMMENT ON TYPE ev.venue IS 'where it happens';
COMMENT ON COLUMN ev.venue.seats IS 'how many fit';
CREATE TYPE ev.status AS ENUM ('draft', 'open', 'sold out', 'over');
ALTER TYPE ev.status ADD VALUE 'cancelled' BEFORE 'over';
COMMENT ON TYPE ev.status IS 'life of an event';
CREATE TYPE ev.price_range AS RANGE (SUBTYPE = numeric, MULTIRANGE_TYPE_NAME = ev.price_ranges);
CREATE TYPE ev.slot AS RANGE (SUBTYPE = float8, SUBTYPE_DIFF = float8mi);
CREATE TYPE ev.later;
CREATE DOMAIN ev.posint AS int DEFAULT 1 CONSTRAINT posint_positive CHECK (VALUE > 0) NOT NULL;
CREATE DOMAIN ev.email AS ev_ext.citext COLLATE "C"
    CONSTRAINT email_has_at CHECK (VALUE ~ '@') CONSTRAINT email_short CHECK (length(VALUE) < 200);
CREATE DOMAIN ev.tags AS text[] CHECK (cardinality(VALUE) < 10);
CREATE DOMAIN ev.code AS varchar(8) COLLATE "POSIX";
ALTER DOMAIN ev.code ADD CONSTRAINT code_upper CHECK (VALUE = upper(VALUE)) NOT VALID;
COMMENT ON DOMAIN ev.posint IS 'one or more';
COMMENT ON CONSTRAINT email_has_at ON DOMAIN ev.email IS 'an address has an at';
CREATE DOMAIN "Ev Quoted"."Odd Domain" AS int;
REVOKE USAGE ON TYPE ev.status FROM PUBLIC;
GRANT USAGE ON TYPE ev.status TO ev_user;
GRANT USAGE ON DOMAIN ev.posint TO ev_staff WITH GRANT OPTION;
ALTER TYPE ev.venue OWNER TO ev_owner;

------------------------------------------------------------------------------
-- 4. Functions, procedures, aggregates.
------------------------------------------------------------------------------

CREATE FUNCTION ev.seats_left(capacity int, sold int DEFAULT 0) RETURNS int
    LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE LEAKPROOF
    RETURN capacity - sold;
CREATE FUNCTION ev.describe(IN v ev.venue, INOUT label text, OUT seats int, VARIADIC extras text[] DEFAULT '{}')
    LANGUAGE plpgsql STABLE PARALLEL RESTRICTED COST 50
    SET search_path = ev, pg_temp SET work_mem = '2MB' AS $$
BEGIN
    label := label || ': ' || v.name || coalesce(' ' || array_to_string(extras, ','), '');
    seats := v.seats;
END $$;
CREATE FUNCTION ev.upcoming(after date) RETURNS SETOF date
    LANGUAGE sql STABLE ROWS 12 SECURITY DEFINER
    AS $$ SELECT after + g FROM generate_series(1, 3) g $$;
CREATE FUNCTION ev.schedule(n int) RETURNS TABLE (day int, slot text)
    LANGUAGE plpgsql IMMUTABLE STRICT AS $$
BEGIN
    RETURN QUERY SELECT g, 'slot ' || g FROM generate_series(1, n) g;
END $$;
CREATE FUNCTION ev.atomic_total(a numeric, b numeric) RETURNS numeric
    LANGUAGE sql IMMUTABLE
BEGIN ATOMIC
    SELECT a + b;
END;
CREATE FUNCTION ev.seats_left(v ev.venue) RETURNS int
    LANGUAGE sql STABLE NOT LEAKPROOF CALLED ON NULL INPUT RETURN v.seats;
CREATE FUNCTION ev.status_label(s ev.status) RETURNS text
    LANGUAGE sql IMMUTABLE RETURN initcap(s::text);
CREATE FUNCTION ev.noop_trigger() RETURNS trigger
    LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END $$;
CREATE FUNCTION ev.on_ddl() RETURNS event_trigger
    LANGUAGE plpgsql AS $$ BEGIN NULL; END $$;
CREATE FUNCTION ev.row_counter() RETURNS bigint
    LANGUAGE internal WINDOW IMMUTABLE AS 'window_row_number';
CREATE FUNCTION ev.anything(anyelement, VARIADIC "any") RETURNS text
    LANGUAGE internal STABLE AS 'text_concat';
CREATE FUNCTION ev.pick(anycompatible, anycompatible) RETURNS anycompatible
    LANGUAGE sql IMMUTABLE AS $$ SELECT coalesce($1, $2) $$;
CREATE FUNCTION ev.set_from_current() RETURNS text LANGUAGE sql
    SET datestyle FROM CURRENT RETURN current_setting('datestyle');
CREATE FUNCTION "Ev Quoted"."Odd Function"("a b" int) RETURNS int LANGUAGE sql RETURN "a b";

CREATE PROCEDURE ev.book(IN event_id int, INOUT seats int, OUT confirmed bool)
    LANGUAGE plpgsql AS $$
BEGIN
    confirmed := seats > 0;
END $$;
CREATE PROCEDURE ev.cleanup() LANGUAGE sql SECURITY DEFINER BEGIN ATOMIC SELECT 1; END;

CREATE FUNCTION ev.sum_sq_step(state bigint, x int) RETURNS bigint
    LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE RETURN state + x::bigint * x;
CREATE AGGREGATE ev.sum_sq(int) (SFUNC = ev.sum_sq_step, STYPE = bigint, INITCOND = '0',
    COMBINEFUNC = int8pl, PARALLEL = SAFE);
CREATE AGGREGATE ev.moving_sum(int4) (SFUNC = int84pl, STYPE = int8, INITCOND = '0',
    MSFUNC = int84pl, MINVFUNC = int84mi, MSTYPE = int8, MINITCOND = '0');
CREATE FUNCTION ev.join_lines(text[]) RETURNS text
    LANGUAGE sql IMMUTABLE RETURN array_to_string($1, E'\n');
CREATE AGGREGATE ev.lines(ORDER BY text) (SFUNC = array_append, STYPE = text[],
    FINALFUNC = ev.join_lines);
CREATE AGGREGATE ev.tally(*) (SFUNC = int8inc, STYPE = int8, INITCOND = '0');
CREATE AGGREGATE ev.sum_sq(numeric) (SFUNC = numeric_add, STYPE = numeric);
SELECT ev.sum_sq(g), ev.moving_sum(g), ev.lines() WITHIN GROUP (ORDER BY g::text DESC), ev.tally(*)
FROM generate_series(1, 4) g;

COMMENT ON FUNCTION ev.seats_left(int, int) IS 'capacity minus sold';
COMMENT ON FUNCTION ev.describe IS 'a label for a venue';
COMMENT ON PROCEDURE ev.book IS 'books seats';
COMMENT ON AGGREGATE ev.sum_sq(int) IS 'sum of squares';
COMMENT ON AGGREGATE ev.lines(ORDER BY text) IS 'one per line';
ALTER FUNCTION ev.upcoming(date) OWNER TO ev_owner;
REVOKE EXECUTE ON FUNCTION ev.upcoming(date) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION ev.upcoming(date) TO ev_user;
GRANT EXECUTE ON FUNCTION ev.seats_left(int, int) TO ev_staff WITH GRANT OPTION;
REVOKE ALL ON PROCEDURE ev.cleanup FROM PUBLIC;
GRANT ALL ON ROUTINE ev.cleanup TO ev_owner;
ALTER FUNCTION ev.status_label(ev.status) DEPENDS ON EXTENSION hstore;

------------------------------------------------------------------------------
-- 5. Operators, operator classes and families, access methods.
------------------------------------------------------------------------------

CREATE OPERATOR ev.### (LEFTARG = int, RIGHTARG = int, FUNCTION = int4pl,
    COMMUTATOR = OPERATOR(ev.###));
CREATE OPERATOR ev.~~~ (RIGHTARG = int, FUNCTION = int4um);
CREATE OPERATOR ev.=== (LEFTARG = text, RIGHTARG = text, FUNCTION = texteq,
    COMMUTATOR = ===, NEGATOR = !==, RESTRICT = eqsel, JOIN = eqjoinsel, HASHES, MERGES);
CREATE OPERATOR ev.!== (LEFTARG = text, RIGHTARG = text, FUNCTION = textne,
    RESTRICT = neqsel, JOIN = neqjoinsel);
CREATE FUNCTION ev.venue_fits(v ev.venue, n int) RETURNS bool
    LANGUAGE sql IMMUTABLE STRICT RETURN v.seats >= n;
CREATE OPERATOR ev.@@@ (LEFTARG = ev.venue, RIGHTARG = int, FUNCTION = ev.venue_fits);
COMMENT ON OPERATOR ev.### (int, int) IS 'adds, slowly';
COMMENT ON OPERATOR ev.~~~ (NONE, int) IS 'negates';

CREATE FUNCTION ev.int4_rev_cmp(int, int) RETURNS int
    LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE RETURN btint4cmp($2, $1);
CREATE FUNCTION ev.int48_rev_cmp(int4, int8) RETURNS int
    LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE RETURN btint84cmp($2, $1);
CREATE OPERATOR FAMILY ev.int_rev_fam USING btree;
CREATE OPERATOR CLASS ev.int4_rev_ops FOR TYPE int4 USING btree FAMILY ev.int_rev_fam AS
    OPERATOR 1 >, OPERATOR 2 >=, OPERATOR 3 =, OPERATOR 4 <=, OPERATOR 5 <,
    FUNCTION 1 ev.int4_rev_cmp(int, int);
ALTER OPERATOR FAMILY ev.int_rev_fam USING btree ADD
    OPERATOR 1 > (int4, int8), OPERATOR 3 = (int4, int8), OPERATOR 5 < (int4, int8),
    FUNCTION 1 ev.int48_rev_cmp(int4, int8);
CREATE OPERATOR CLASS ev.text_alt_ops FOR TYPE text USING hash AS
    OPERATOR 1 ev.===, FUNCTION 1 hashtext(text);
CREATE OPERATOR FAMILY ev.empty_fam USING gin;
COMMENT ON OPERATOR CLASS ev.int4_rev_ops USING btree IS 'largest first';
COMMENT ON OPERATOR FAMILY ev.int_rev_fam USING btree IS 'reversed integers';

CREATE ACCESS METHOD ev_btree TYPE INDEX HANDLER bthandler;
CREATE ACCESS METHOD ev_heap TYPE TABLE HANDLER heap_tableam_handler;
COMMENT ON ACCESS METHOD ev_btree IS 'a btree by another name';
CREATE OPERATOR CLASS ev.int4_ev_ops DEFAULT FOR TYPE int4 USING ev_btree AS
    OPERATOR 1 <, OPERATOR 2 <=, OPERATOR 3 =, OPERATOR 4 >=, OPERATOR 5 >,
    FUNCTION 1 btint4cmp(int4, int4);

------------------------------------------------------------------------------
-- 6. Casts, collations, conversions.
------------------------------------------------------------------------------

CREATE FUNCTION ev.venue_text(ev.venue) RETURNS text
    LANGUAGE sql IMMUTABLE RETURN $1.name || ' (' || $1.city || ')';
CREATE CAST (ev.venue AS text) WITH FUNCTION ev.venue_text(ev.venue) AS ASSIGNMENT;
CREATE CAST (text AS ev.status) WITH INOUT;
CREATE CAST (ev_ext.citext AS bytea) WITHOUT FUNCTION;
CREATE CAST (int4 AS ev.status) WITH INOUT AS IMPLICIT;
COMMENT ON CAST (ev.venue AS text) IS 'name and city';

CREATE COLLATION ev.nocase (PROVIDER = icu, LOCALE = 'und-u-ks-level2', DETERMINISTIC = false);
CREATE COLLATION ev.ruled (PROVIDER = icu, LOCALE = 'und', RULES = '&a < z');
CREATE COLLATION ev.c_utf8 (PROVIDER = builtin, LOCALE = 'C.UTF-8');
CREATE COLLATION ev.my_c FROM "C";
CREATE COLLATION ev.posix_too (LC_COLLATE = 'POSIX', LC_CTYPE = 'POSIX');
COMMENT ON COLLATION ev.nocase IS 'ignores case';

CREATE DEFAULT CONVERSION ev.latin1_in FOR 'LATIN1' TO 'UTF8' FROM iso8859_1_to_utf8;
CREATE CONVERSION ev.latin1_out FOR 'UTF8' TO 'LATIN1' FROM utf8_to_iso8859_1;
COMMENT ON CONVERSION ev.latin1_in IS 'from Latin-1';

------------------------------------------------------------------------------
-- 7. Text search, from the built-in C functions.
------------------------------------------------------------------------------

CREATE TEXT SEARCH PARSER ev.words (START = prsd_start, GETTOKEN = prsd_nexttoken,
    END = prsd_end, LEXTYPES = prsd_lextype, HEADLINE = prsd_headline);
CREATE TEXT SEARCH PARSER ev.bare (START = prsd_start, GETTOKEN = prsd_nexttoken,
    END = prsd_end, LEXTYPES = prsd_lextype);
CREATE TEXT SEARCH TEMPLATE ev.plain (INIT = dsimple_init, LEXIZE = dsimple_lexize);
CREATE TEXT SEARCH TEMPLATE ev.no_init (LEXIZE = dsimple_lexize);
CREATE TEXT SEARCH DICTIONARY ev.stop_en (TEMPLATE = ev.plain, STOPWORDS = english, ACCEPT = false);
CREATE TEXT SEARCH DICTIONARY ev.stem_en (TEMPLATE = snowball, LANGUAGE = english);
CREATE TEXT SEARCH DICTIONARY ev.syn (TEMPLATE = synonym, SYNONYMS = synonym_sample);
CREATE TEXT SEARCH CONFIGURATION ev.agency (PARSER = ev.words);
ALTER TEXT SEARCH CONFIGURATION ev.agency
    ADD MAPPING FOR asciiword, word WITH ev.syn, ev.stop_en, ev.stem_en;
ALTER TEXT SEARCH CONFIGURATION ev.agency ADD MAPPING FOR int, uint WITH simple;
CREATE TEXT SEARCH CONFIGURATION ev.english_copy (COPY = pg_catalog.english);
ALTER TEXT SEARCH CONFIGURATION ev.english_copy DROP MAPPING FOR email, url, url_path;
COMMENT ON TEXT SEARCH PARSER ev.words IS 'the default parser again';
COMMENT ON TEXT SEARCH TEMPLATE ev.plain IS 'simple';
COMMENT ON TEXT SEARCH DICTIONARY ev.stop_en IS 'drops stop words';
COMMENT ON TEXT SEARCH CONFIGURATION ev.agency IS 'for event blurbs';
ALTER TEXT SEARCH DICTIONARY ev.stem_en OWNER TO ev_owner;
SELECT to_tsvector('ev.agency', 'The Concerts of 2025 are booked');

------------------------------------------------------------------------------
-- 8. A table or two, languages, large objects.
------------------------------------------------------------------------------

CREATE TABLE ev.events (
    id      ev.posint PRIMARY KEY,
    title   text COLLATE ev.nocase,
    venue   ev.venue,
    state   ev.status DEFAULT 'draft',
    contact ev.email,
    prices  ev.price_range,
    attrs   ev_ext.hstore
);
CREATE INDEX events_id_rev ON ev.events (id ev.int4_rev_ops);
CREATE INDEX events_id_ev ON ev.events USING ev_btree (id);
CREATE TABLE ev.ledger (k int, v text) USING ev_heap;
CREATE TRIGGER events_noop BEFORE INSERT ON ev.events FOR EACH ROW EXECUTE FUNCTION ev.noop_trigger();
INSERT INTO ev.events VALUES
    (1, 'Spring Concert', ROW('Hall', 'Oslo', 400), 'open', 'box@hall.example', '[10,50)', 'a=>1'),
    (2, 'Winter Fair', ROW('Square', 'Bergen', 2000), 'draft', NULL, '[0,0]', NULL);

-- A second PL/pgSQL, with handler functions of its own so that pg_dump
-- writes the language out in full.
CREATE FUNCTION ev.ev_pl_handler() RETURNS language_handler
    LANGUAGE c AS '$libdir/plpgsql', 'plpgsql_call_handler';
CREATE FUNCTION ev.ev_pl_inline(internal) RETURNS void
    LANGUAGE c STRICT AS '$libdir/plpgsql', 'plpgsql_inline_handler';
CREATE FUNCTION ev.ev_pl_validator(oid) RETURNS void
    LANGUAGE c STRICT AS '$libdir/plpgsql', 'plpgsql_validator';
CREATE TRUSTED LANGUAGE ev_plpgsql HANDLER ev.ev_pl_handler
    INLINE ev.ev_pl_inline VALIDATOR ev.ev_pl_validator;
COMMENT ON LANGUAGE ev_plpgsql IS 'plpgsql by another name';
GRANT USAGE ON LANGUAGE ev_plpgsql TO ev_user;
REVOKE USAGE ON LANGUAGE ev_plpgsql FROM PUBLIC;
CREATE FUNCTION ev.in_other_language() RETURNS int LANGUAGE ev_plpgsql AS $$ BEGIN RETURN 7; END $$;

SELECT lo_from_bytea(70001, '\x416765'::bytea);
SELECT lo_create(70002);
SELECT lo_create(70003);
COMMENT ON LARGE OBJECT 70001 IS 'the poster';
ALTER LARGE OBJECT 70002 OWNER TO ev_owner;
GRANT SELECT ON LARGE OBJECT 70001 TO ev_user;
GRANT SELECT, UPDATE ON LARGE OBJECT 70002 TO PUBLIC;

------------------------------------------------------------------------------
-- 9. Foreign data.
------------------------------------------------------------------------------

CREATE FOREIGN DATA WRAPPER ev_dummy OPTIONS (debug 'true');
CREATE FOREIGN DATA WRAPPER ev_checked HANDLER ev_ext.postgres_fdw_handler VALIDATOR postgresql_fdw_validator;
COMMENT ON FOREIGN DATA WRAPPER ev_dummy IS 'does nothing';
GRANT USAGE ON FOREIGN DATA WRAPPER ev_dummy TO ev_owner WITH GRANT OPTION;
CREATE SERVER ev_nowhere FOREIGN DATA WRAPPER ev_dummy OPTIONS (host 'nowhere.invalid', port '1');
CREATE SERVER ev_self TYPE 'postgres' VERSION '19' FOREIGN DATA WRAPPER postgres_fdw
    OPTIONS (host '@RUN@', port '5432', dbname 'postgres');
CREATE SERVER ev_files FOREIGN DATA WRAPPER file_fdw;
COMMENT ON SERVER ev_self IS 'ourselves';
ALTER SERVER ev_nowhere OWNER TO ev_owner;
GRANT USAGE ON FOREIGN SERVER ev_self TO ev_user;
CREATE USER MAPPING FOR ev_user SERVER ev_self OPTIONS (user 'postgres');
CREATE USER MAPPING FOR PUBLIC SERVER ev_nowhere;
CREATE USER MAPPING FOR CURRENT_USER SERVER ev_nowhere OPTIONS (user 'me', password 'not-a-secret');
CREATE USER MAPPING FOR ev_owner SERVER ev_files;
CREATE FOREIGN TABLE ev.remote_events (
    id      int OPTIONS (column_name 'id') NOT NULL,
    title   text
) SERVER ev_self OPTIONS (schema_name 'ev', table_name 'events');
CREATE FOREIGN TABLE ev.tickets_csv (n int, who text)
    SERVER ev_files OPTIONS (filename '@RUN@/tickets.csv', format 'csv', header 'true');
CREATE FOREIGN TABLE "Ev Quoted"."Odd Foreign" (x int) SERVER ev_nowhere;
COMMENT ON FOREIGN TABLE ev.remote_events IS 'the events, seen through postgres_fdw';

------------------------------------------------------------------------------
-- 10. Publications and a subscription.
------------------------------------------------------------------------------

CREATE TABLE ev.sales (id int PRIMARY KEY, event_id int, amount numeric,
    note text, total numeric GENERATED ALWAYS AS (amount * 2) STORED);
CREATE PUBLICATION ev_all FOR ALL TABLES WITH (publish = 'insert, update');
CREATE PUBLICATION ev_some FOR TABLE ev.events (id, title, state), ev.sales WHERE (amount > 0)
    WITH (publish_via_partition_root = true, publish_generated_columns = stored);
--@ error 42P01
CREATE PUBLICATION ev_schema FOR TABLES IN SCHEMA ev, TABLE ev_ext.nothing_here;
CREATE PUBLICATION ev_schema FOR TABLES IN SCHEMA ev;
CREATE PUBLICATION ev_empty;
CREATE PUBLICATION ev_most FOR ALL TABLES EXCEPT (TABLE ev.sales, ev.events), ALL SEQUENCES;
CREATE PUBLICATION ev_seqs FOR ALL SEQUENCES;
ALTER PUBLICATION ev_empty OWNER TO ev_owner;
COMMENT ON PUBLICATION ev_some IS 'what the box office needs';
CREATE SUBSCRIPTION ev_sub CONNECTION 'host=@RUN@ port=5432 dbname=postgres user=postgres'
    PUBLICATION ev_all WITH (connect = false);
COMMENT ON SUBSCRIPTION ev_sub IS 'never connects';
CREATE USER MAPPING FOR postgres SERVER ev_self OPTIONS (user 'postgres');
CREATE SUBSCRIPTION ev_sub_server SERVER ev_self PUBLICATION ev_some, ev_seqs
    WITH (connect = false, binary = true, streaming = off, origin = none);

------------------------------------------------------------------------------
-- 11. Event triggers, default privileges.
------------------------------------------------------------------------------

CREATE EVENT TRIGGER ev_ddl_start ON ddl_command_start
    WHEN TAG IN ('CREATE TABLE', 'DROP TABLE') EXECUTE FUNCTION ev.on_ddl();
CREATE EVENT TRIGGER ev_ddl_end ON ddl_command_end EXECUTE FUNCTION ev.on_ddl();
CREATE EVENT TRIGGER ev_drop ON sql_drop EXECUTE FUNCTION ev.on_ddl();
CREATE EVENT TRIGGER ev_rewrite ON table_rewrite EXECUTE FUNCTION ev.on_ddl();
ALTER EVENT TRIGGER ev_drop DISABLE;
ALTER EVENT TRIGGER ev_rewrite ENABLE REPLICA;
ALTER EVENT TRIGGER ev_ddl_end ENABLE ALWAYS;
--@ error 42501
ALTER EVENT TRIGGER ev_ddl_end OWNER TO ev_owner;
COMMENT ON EVENT TRIGGER ev_ddl_start IS 'watches tables come and go';

ALTER DEFAULT PRIVILEGES FOR ROLE ev_owner IN SCHEMA ev GRANT SELECT ON TABLES TO ev_user;
ALTER DEFAULT PRIVILEGES FOR ROLE ev_owner IN SCHEMA ev GRANT EXECUTE ON FUNCTIONS TO ev_staff;
ALTER DEFAULT PRIVILEGES FOR ROLE ev_owner REVOKE EXECUTE ON FUNCTIONS FROM PUBLIC;
ALTER DEFAULT PRIVILEGES FOR ROLE ev_owner GRANT USAGE ON TYPES TO ev_staff;
ALTER DEFAULT PRIVILEGES FOR ROLE ev_owner GRANT USAGE ON SCHEMAS TO ev_user;
ALTER DEFAULT PRIVILEGES FOR ROLE ev_owner GRANT SELECT ON LARGE OBJECTS TO ev_user;
ALTER DEFAULT PRIVILEGES IN SCHEMA ev GRANT USAGE, SELECT ON SEQUENCES TO ev_staff;

-- Things the owner makes, which the defaults apply to.
--@ session owner user=ev_owner
CREATE FUNCTION ev.owned_fn() RETURNS int LANGUAGE sql RETURN 1;
CREATE TYPE ev.owned_type AS ENUM ('x');
CREATE SCHEMA ev_owned;
SELECT lo_create(70004);
--@ session main

------------------------------------------------------------------------------
-- 12. psql: functions, procedures and aggregates.
------------------------------------------------------------------------------

--@ psql
SET search_path = ev, public;
\echo '-- \\df'
\df
\df+
\echo '-- \\df by kind'
\dfa
\dfn
\dfp
\dft
\dfw
\dfwS row_number
\dfa+ ev.*
\dfnt ev.*
\dfpx
\echo '-- \\df with name and argument patterns'
\df ev.seats_left
\df ev.seats_left int
\df ev.seats_left ev.venue
\df ev.seats_left integer integer
\df ev.s*
\df ev.(describe|schedule)
\df *.status*
\df "Ev Quoted".*
\df "Ev Quoted"."Odd Function"
\df nothing_like_this
\df ev.pick anycompatible
\df+ ev.describe
\dfx+ ev.upcoming
\dfS+ pg_catalog.lower
--@ end psql

--@ psql
SET search_path = ev, public;
\echo '-- \\da'
\da
\da ev.*
\da ev.sum_sq
\daS pg_catalog.sum
\dax ev.lines
\da nothing
--@ end psql

--@ psql
\echo '-- \\sf'
\sf ev.seats_left(int, int)
\sf+ ev.seats_left(int, int)
\sf ev.seats_left(ev.venue)
\sf ev.describe
\sf+ ev.describe
\sf ev.upcoming
\sf ev.schedule
\sf+ ev.atomic_total
\sf ev.book
\sf+ ev.cleanup
\sf ev.row_counter
\sf ev.set_from_current
\sf "Ev Quoted"."Odd Function"
\sf ev.in_other_language
\set ON_ERROR_STOP off
\sf ev.seats_left
\sf ev.sum_sq(int)
\sf ev.nothing
--@ end psql

------------------------------------------------------------------------------
-- 13. psql: types, domains, operators, classes and families.
------------------------------------------------------------------------------

--@ psql
SET search_path = ev, public;
\echo '-- \\dT'
\dT
\dT+
\dT ev.*
\dT+ ev.status
\dT ev.price*
\dT "Ev Quoted".*
\dTx+ ev.venue
\dT ev.posint
\dT nothing
\dTS int*
\dT+ ev_ext.*
\echo '-- \\dD'
\dD
\dD+
\dD ev.e*
\dDx+ ev.code
\dDS information_schema.*
\d ev.venue
--@ end psql

--@ psql
SET search_path = ev, public;
\echo '-- \\do'
\do
\do+
\do ev.*
\do ev.###
\do ev.=== text text
\do ev.~~~ - integer
\do * ev.venue
\do * venue
\do+ ev.@@@
\dox ev.!==
\doS+ pg_catalog.~~
\do nothing
--@ end psql

--@ psql
\echo '-- \\dA'
\dA
\dA+
\dA ev*
\dAx+ ev_btree
\dA nothing
\echo '-- \\dAc'
\dAc btree int4
\dAc+ btree int4
\dAc ev_btree
\dAc hash text
\dAcx btree int4
\dAc * ev_ext.*
\echo '-- \\dAf'
\dAf btree int4
\dAf+ btree ev.*
\dAf gin ev.*
\dAf * int4
\dAfx hash
\echo '-- \\dAo'
\dAo btree ev.int_rev_fam
\dAo+ btree ev.int_rev_fam
\dAo hash ev.text_alt_ops
\dAo ev_btree
\echo '-- \\dAp'
\dAp btree ev.int_rev_fam
\dAp+ btree ev.int_rev_fam
\dAp * ev.*
\dApx ev_btree
--@ end psql

------------------------------------------------------------------------------
-- 14. psql: casts, collations, conversions, text search.
------------------------------------------------------------------------------

--@ psql
SET search_path = ev, public;
\echo '-- \\dC'
\dC ev.*
\dC+ ev.*
\dC ev.status
\dC text
\dCx+ ev.venue
\dC nothing
\echo '-- \\dO'
\dO
\dO+
\dO ev.*
\dO ev.no*
\dOx+ ev.ruled
\dOS "C"
\echo '-- \\dc'
\dc
\dc+
\dc ev.*
\dcx+ ev.latin1_in
\dcS *latin1*
--@ end psql

--@ psql
SET search_path = ev, public;
\echo '-- \\dF'
\dF
\dF+
\dF ev.*
\dF+ ev.agency
\dF+ ev.english_copy
\dFx ev.agency
\echo '-- \\dFd'
\dFd
\dFd+
\dFd ev.s*
\dFdx+ ev.stop_en
\echo '-- \\dFp'
\dFp
\dFp+
\dFp ev.*
\dFp+ ev.words
\dFpx ev.bare
\echo '-- \\dFt'
\dFt
\dFt+
\dFt ev.*
\dFtx+ ev.no_init
\dFt nothing
--@ end psql

------------------------------------------------------------------------------
-- 15. psql: roles, schemas, languages, large objects, settings.
------------------------------------------------------------------------------

--@ psql
\echo '-- \\du'
\du
\du+
\du ev_*
\du "Ev Mixed"
\duS pg_*
\dux ev_admin
\du+ nothing
\echo '-- \\dg'
\dg
\dg+ ev_*
\dgS+ pg_monitor
\dgx ev_staff
\echo '-- \\drg'
\drg
\drg ev_*
\drgS
\drgS pg_*
\drgx ev_user
\echo '-- \\drds'
\drds
\drds ev_user
\drds * postgres
\drds * template1
\drdsx ev_*
\drds nothing
--@ end psql

--@ psql
\echo '-- \\dn'
\dn
\dn+
\dn ev*
\dn+ ev
\dnS
\dnS+ pg_*
\dnx "Ev Quoted"
\dn nothing
\echo '-- \\dL'
\dL
\dL+
\dLS
\dLS+
\dLx+ ev_plpgsql
\dL nothing
\echo '-- \\dl'
\dl
\dl+
\dlx
\lo_list
\lo_list+
\lo_listx
--@ end psql

--@ psql
\echo '-- \\dconfig'
\dconfig work_mem
\dconfig+ work_mem
\dconfig *page_cost
\dconfig+ enable_*join
\dconfig lc_*
\dconfigx+ shared_buffers
\dconfig server_*
\dconfig nothing_like_this
\echo '-- custom parameters, once plpgsql is loaded'
DO $$ BEGIN END $$;
\dconfig plpgsql.*
\dconfig+ plpgsql.extra_*
\echo '-- \\dconfig without a pattern: the settings that are not defaults'
\dconfig
--@ end psql

--@ psql
\echo '-- \\db'
\db
\db ev*
\dbx ev_space
\db nothing
\echo '-- \\l'
\l
\l postgres
\l template*
\lx postgres
\l nothing
--@ end psql

------------------------------------------------------------------------------
-- 16. psql: foreign data, event triggers, publications, extensions.
------------------------------------------------------------------------------

--@ psql
\echo '-- \\dew'
\dew
\dew+
\dew ev_*
\dewx+ ev_checked
\echo '-- \\des'
\des
\des+
\des ev_*
\desx+ ev_self
\echo '-- \\deu'
\deu
\deu+
\deu ev_*
\deux+ ev_user
\echo '-- \\det: none visible on the default search path'
\det
SET search_path = ev, public;
\det
\det+
\det ev.*
\detx+ "Ev Quoted".*
\det nothing
--@ end psql

--@ psql
\echo '-- \\dy'
\dy
\dy+
\dy ev_ddl*
\dyx+ ev_rewrite
\dy nothing
--@ end psql

--@ psql
\echo '-- \\dRp'
\dRp
\dRp+
\dRp ev_s*
\dRp+ ev_some
\dRpx+ ev_all
\dRp+ ev_most
\dRp nothing
\echo '-- \\dRs'
\dRs
\dRs+
\dRsx+ ev_sub
\dRs+ *server
\dRs nothing
--@ end psql

--@ psql
\echo '-- \\dx'
\dx
\dx+ tsm_system_rows
\dx+ file_fdw
\dx h*
\dxx plpgsql
\dx nothing
--@ end psql

--@ psql
SET search_path = ev, public;
\echo '-- \\dd'
\dd
\dd ev.*
\dd ev.int*
\ddS pg_catalog.lower
\echo '-- \\ddp'
\ddp
\ddp ev
\ddpx ev_*
--@ end psql

------------------------------------------------------------------------------
-- 17. As a role that sees less, and the catalog queries themselves.
------------------------------------------------------------------------------

--@ session user user=ev_user
--@ psql
SELECT current_user, current_setting('search_path') AS path, current_setting('work_mem') AS work_mem;
\df+ ev.upcoming
\dT+ ev.status
\du+ ev_user
\drg ev_*
\drds
\dconfig+ work_mem
\dconfig search_path
\des+
\deu+
\dew+
\dRp
\dRs
\dl+
\dL+ ev_plpgsql
\dn+ ev
\dy
\l postgres
\db
\set ON_ERROR_STOP off
\sf ev.upcoming
--@ end psql

--@ session guest user=ev_guest
--@ psql
\deu+
\dconfig+ commit_siblings
\drds ev_owner
--@ end psql
--@ session main

--@ psql --echo-hidden
\df+ ev.seats_left
\dT+ ev.status
\dRp+ ev_some
\drg ev_user
--@ end psql

------------------------------------------------------------------------------
-- 18. Change things, describe again.
------------------------------------------------------------------------------

ALTER FUNCTION ev.seats_left(int, int) VOLATILE NOT LEAKPROOF;
ALTER FUNCTION ev.describe RESET ALL;
ALTER ROUTINE ev.upcoming(date) RENAME TO next_days;
ALTER TYPE ev.status RENAME VALUE 'over' TO 'finished';
ALTER DOMAIN ev.code VALIDATE CONSTRAINT code_upper;
ALTER DOMAIN ev.posint DROP NOT NULL;
ALTER ROLE ev_user RESET work_mem;
ALTER ROLE ev_admin NOREPLICATION LOGIN;
REVOKE ev_staff FROM ev_guest;
ALTER PUBLICATION ev_some DROP TABLE ev.sales;
ALTER PUBLICATION ev_empty ADD TABLES IN SCHEMA ev_empty;
ALTER SUBSCRIPTION ev_sub SET (synchronous_commit = 'on', binary = true);
ALTER EVENT TRIGGER ev_drop ENABLE;
ALTER SERVER ev_nowhere OPTIONS (SET port '2', ADD dbname 'x');
ALTER EXTENSION tsm_system_rows SET SCHEMA public;
DROP OPERATOR CLASS ev.int4_ev_ops USING ev_btree CASCADE;

--@ psql
\df+ ev.seats_left
\df ev.next_days
\dT+ ev.status
\dD+ ev.*
\du ev_*
\drg ev_*
\drds ev_user
\dRp+ ev_some
\dRp+ ev_empty
\dRs+
\dy
\des+ ev_nowhere
\dx tsm_system_rows
\dAc ev_btree
--@ end psql
