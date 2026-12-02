-- Databases and tablespaces.
--
-- Part one makes databases from template0, template1 and a database of the
-- test's own, with every encoding and locale provider, connects to them as
-- several roles, alters and drops them.  Part two makes tablespaces in
-- directories under the cluster's own directory, moves tables, indexes and
-- whole databases between them, and reads everything back after a clean
-- restart and after a crash.
--
-- The state probe and pg_dump only look at the database "postgres", so the
-- other databases are read here, statement by statement.

CREATE ROLE dba LOGIN CREATEDB;
CREATE ROLE app LOGIN;
CREATE ROLE reader LOGIN;

-- The columns of pg_database that do not depend on the platform's
-- collation library version.
CREATE VIEW db_info AS
SELECT d.datname, pg_encoding_to_char(d.encoding) AS encoding, d.datlocprovider,
       d.datistemplate, d.datallowconn, d.datconnlimit, d.datcollate, d.datctype,
       d.datlocale, d.daticurules, d.dattablespace, t.spcname,
       pg_get_userbyid(d.datdba) AS owner, d.oid, d.datfrozenxid
FROM pg_database d JOIN pg_tablespace t ON t.oid = d.dattablespace;

SELECT * FROM db_info ORDER BY datname;

-- ---------------------------------------------------------------------
-- Part one: databases
-- ---------------------------------------------------------------------

CREATE DATABASE plain_db;
CREATE DATABASE fc_db TEMPLATE template0 STRATEGY file_copy;
CREATE DATABASE latin1_db TEMPLATE template0 ENCODING 'LATIN1' LOCALE 'C' CONNECTION LIMIT 5;
CREATE DATABASE en_db WITH TEMPLATE = template0 ENCODING = 'UTF8'
    LC_COLLATE = 'en_US.UTF-8' LC_CTYPE = 'en_US.UTF-8' OID = 50000;
CREATE DATABASE icu_db TEMPLATE template0 LOCALE_PROVIDER icu ICU_LOCALE 'en-US';
CREATE DATABASE icu_rules_db TEMPLATE template0 LOCALE_PROVIDER icu
    ICU_LOCALE 'en-US' ICU_RULES '&a < c';
CREATE DATABASE bi_db TEMPLATE template0 LOCALE_PROVIDER builtin BUILTIN_LOCALE 'C.UTF-8';
CREATE DATABASE bi_fast_db TEMPLATE template0 STRATEGY = FILE_COPY
    LOCALE_PROVIDER builtin BUILTIN_LOCALE 'PG_UNICODE_FAST';

-- Combinations that do not work.
--@ error 22023
CREATE DATABASE bad TEMPLATE template1 ENCODING 'LATIN1';
--@ error 22023
CREATE DATABASE bad TEMPLATE template0 ENCODING 'LATIN1' LOCALE 'en_US.UTF-8';
--@ error 42809
CREATE DATABASE bad TEMPLATE template0 LOCALE 'no_such_locale';
--@ error 22023
CREATE DATABASE bad LOCALE_PROVIDER icu ICU_LOCALE 'en-US';
--@ error 42809
CREATE DATABASE bad TEMPLATE template0 ENCODING 'LATIN1' LOCALE 'C'
    LOCALE_PROVIDER builtin BUILTIN_LOCALE 'C.UTF-8';
--@ error 42P17
CREATE DATABASE bad TEMPLATE template0 LOCALE_PROVIDER libc ICU_LOCALE 'en-US';
--@ error 42P17
CREATE DATABASE bad TEMPLATE template0 LOCALE_PROVIDER libc ICU_RULES '&a < b';
--@ error 42P17
CREATE DATABASE bad TEMPLATE template0 LOCALE_PROVIDER nope;
--@ error 42809
CREATE DATABASE bad TEMPLATE template0 LOCALE_PROVIDER builtin BUILTIN_LOCALE 'en_US';
--@ error 22023
CREATE DATABASE bad STRATEGY bogus;
--@ error 22023
CREATE DATABASE bad CONNECTION LIMIT -5;
--@ error 3D000
CREATE DATABASE bad TEMPLATE no_such_db;
--@ error 42P04
CREATE DATABASE plain_db;
--@ error 42601
CREATE DATABASE bad ENCODING 'UTF8' ENCODING 'UTF8';
BEGIN;
--@ error 25001
CREATE DATABASE in_tx;
ROLLBACK;

SELECT * FROM db_info ORDER BY datname;

-- A role with CREATEDB but not superuser.
--@ session dba user=dba
CREATE DATABASE dba_db;
--@ error 42501
CREATE DATABASE dba_bad OWNER app;
--@ session app user=app
--@ error 42501
CREATE DATABASE app_db;

-- The same strings, sorted and case-mapped under each database's locale.
--@ session s_c dbname=fc_db
SELECT current_database(), x FROM (VALUES ('apple'), ('Apple'), ('banana'), ('cherry'),
    ('Cherry'), ('_under'), ('ébène'), ('zebra'), ('Zebra'), ('10'), ('9'), ('æble')) v(x)
ORDER BY x;
SELECT upper('straße ǆ éa'), lower('ÀÉÎ'), initcap('hello wORLD ǆemal'),
       'É' ~* 'é' AS ci, 'ä' ~ '^\w$' AS word;
--@ session s_en dbname=en_db
SELECT current_database(), x FROM (VALUES ('apple'), ('Apple'), ('banana'), ('cherry'),
    ('Cherry'), ('_under'), ('ébène'), ('zebra'), ('Zebra'), ('10'), ('9'), ('æble')) v(x)
ORDER BY x;
SELECT upper('straße ǆ éa'), lower('ÀÉÎ'), initcap('hello wORLD ǆemal'),
       'É' ~* 'é' AS ci, 'ä' ~ '^\w$' AS word;
--@ session s_icu dbname=icu_db
SELECT current_database(), x FROM (VALUES ('apple'), ('Apple'), ('banana'), ('cherry'),
    ('Cherry'), ('_under'), ('ébène'), ('zebra'), ('Zebra'), ('10'), ('9'), ('æble')) v(x)
ORDER BY x;
SELECT upper('straße ǆ éa'), lower('ÀÉÎ'), initcap('hello wORLD ǆemal'),
       'É' ~* 'é' AS ci, 'ä' ~ '^\w$' AS word;
--@ session s_rules dbname=icu_rules_db
SELECT current_database(), x FROM (VALUES ('apple'), ('Apple'), ('banana'), ('cherry'),
    ('Cherry'), ('_under'), ('ébène'), ('zebra'), ('Zebra'), ('10'), ('9'), ('æble')) v(x)
ORDER BY x;
--@ session s_bi dbname=bi_db
SELECT current_database(), x FROM (VALUES ('apple'), ('Apple'), ('banana'), ('cherry'),
    ('Cherry'), ('_under'), ('ébène'), ('zebra'), ('Zebra'), ('10'), ('9'), ('æble')) v(x)
ORDER BY x;
SELECT upper('straße ǆ éa'), lower('ÀÉÎ'), initcap('hello wORLD ǆemal'),
       'É' ~* 'é' AS ci, 'ä' ~ '^\w$' AS word;
--@ session s_fast dbname=bi_fast_db
SELECT upper('straße ǆ éa'), lower('ÀÉÎ'), initcap('hello wORLD ǆemal'),
       'É' ~* 'é' AS ci, 'ä' ~ '^\w$' AS word;
SELECT x FROM (VALUES ('apple'), ('Apple'), ('B'), ('a')) v(x) ORDER BY x COLLATE "unicode";
--@ session s_latin dbname=latin1_db
SHOW server_encoding;
SELECT 'ébène' AS word, length('ébène'), octet_length('ébène'), upper('ébène');
--@ error 22P05
SELECT '€uro';
CREATE TABLE words (w text);
INSERT INTO words VALUES ('ÿ'), ('a'), ('é'), ('Z');
GRANT SELECT ON words TO reader;
SELECT w, ascii(w) FROM words ORDER BY w;
--@ disconnect s_c
--@ disconnect s_en
--@ disconnect s_icu
--@ disconnect s_rules
--@ disconnect s_bi
--@ disconnect s_fast

-- A database of our own, with objects in it, used as a template.
--@ session main
CREATE DATABASE shop OWNER app;
--@ session shop_app user=app dbname=shop
SELECT current_database(), current_user, session_user;
CREATE TABLE items (id int PRIMARY KEY, name text NOT NULL, price numeric(8,2) NOT NULL);
INSERT INTO items SELECT g, 'item ' || g, g * 1.25 FROM generate_series(1, 200) g;
CREATE SEQUENCE order_seq START 100;
SELECT nextval('order_seq'), nextval('order_seq');
CREATE VIEW cheap AS SELECT id, name FROM items WHERE price < 5;
CREATE FUNCTION item_total() RETURNS numeric LANGUAGE sql RETURN (SELECT sum(price) FROM items);
SELECT item_total(), count(*) FROM items;
ALTER DATABASE shop SET work_mem = '3MB';
--@ session main
ALTER ROLE reader IN DATABASE shop SET datestyle = 'German, DMY';
ALTER DATABASE shop SET enable_seqscan = off;
--@ error 55006
CREATE DATABASE shop_copy TEMPLATE shop;
--@ disconnect shop_app
CREATE DATABASE shop_copy TEMPLATE shop STRATEGY file_copy;
CREATE DATABASE shop_two TEMPLATE shop OWNER reader;
COMMENT ON DATABASE shop IS 'the shop';
COMMENT ON DATABASE shop_two IS 'a copy of the shop';

-- The copy has the template's objects and data, not its settings.
--@ session copy1 dbname=shop_copy
SELECT current_database(), count(*), sum(price), min(name), max(id) FROM items;
SELECT nextval('order_seq');
SELECT item_total(), (SELECT count(*) FROM cheap);
SHOW work_mem;
SHOW enable_seqscan;
SELECT c.relname, c.relkind, pg_get_userbyid(c.relowner)
FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace ORDER BY c.relname;
CREATE TABLE only_in_copy (x int);
CREATE ROLE made_in_copy;

-- Roles are shared; tables are not.
--@ session main
SELECT to_regclass('only_in_copy'), to_regclass('items');
SELECT rolname, rolcanlogin FROM pg_roles WHERE rolname IN ('made_in_copy', 'app') ORDER BY 1;
--@ error 0A000
SELECT * FROM shop.public.items;

-- Settings per database, and per role in a database.
--@ session shop_reader user=reader dbname=shop
SHOW work_mem;
SHOW enable_seqscan;
SHOW datestyle;
SELECT date '2025-03-04';
--@ session shop_su dbname=shop
SHOW datestyle;
SHOW work_mem;
--@ disconnect shop_reader
--@ disconnect shop_su
--@ session main
SELECT coalesce(d.datname, '-') AS db, coalesce(r.rolname, '-') AS role, s.setconfig
FROM pg_db_role_setting s
LEFT JOIN pg_database d ON d.oid = s.setdatabase
LEFT JOIN pg_roles r ON r.oid = s.setrole
ORDER BY 1, 2;
ALTER DATABASE shop RESET enable_seqscan;
ALTER DATABASE shop_two SET work_mem = '7MB';
ALTER DATABASE shop_two RESET ALL;
SELECT d.datname, s.setconfig FROM pg_db_role_setting s
JOIN pg_database d ON d.oid = s.setdatabase ORDER BY 1;
SELECT d.datname, s.description, shobj_description(d.oid, 'pg_database')
FROM pg_shdescription s JOIN pg_database d ON d.oid = s.objoid
WHERE s.classoid = 'pg_database'::regclass ORDER BY 1;

-- Renames and owners.
ALTER DATABASE shop_two RENAME TO shop_2;
--@ error 0A000
ALTER DATABASE postgres RENAME TO main_db;
--@ error 42P04
ALTER DATABASE shop_2 RENAME TO shop;
ALTER DATABASE shop_2 OWNER TO app;
--@ session app
--@ error 42501
ALTER DATABASE shop_2 OWNER TO reader;
-- Renaming needs CREATEDB as well as ownership.
--@ error 42501
ALTER DATABASE shop_2 RENAME TO shop_by_app;
--@ error 42501
ALTER DATABASE en_db SET work_mem = '1MB';

-- A connection limit.  Superusers do not count against it.
--@ session main
ALTER DATABASE shop CONNECTION LIMIT 1;
--@ session lim1 user=reader dbname=shop
SELECT current_user, current_database();
--@ session lim2 user=reader dbname=shop
SELECT current_user, current_database();
--@ session lim_su dbname=shop
SELECT usename, application_name FROM pg_stat_activity WHERE datname = 'shop' ORDER BY 2;
--@ disconnect lim1
--@ session lim2
SELECT current_user, current_database();
--@ disconnect lim2
--@ disconnect lim_su
--@ session main
ALTER DATABASE shop WITH CONNECTION LIMIT = -1;

-- Refusing connections, then a template that a CREATEDB role may copy.
ALTER DATABASE plain_db ALLOW_CONNECTIONS false;
--@ session p1 dbname=plain_db
SELECT current_database();
--@ session main
ALTER DATABASE plain_db WITH ALLOW_CONNECTIONS true IS_TEMPLATE true;
--@ session p1
SELECT current_database();
CREATE TABLE tpl_marker AS SELECT 'from the template' AS note;
GRANT SELECT ON tpl_marker TO dba;
--@ disconnect p1
--@ session dba
CREATE DATABASE from_tpl TEMPLATE plain_db;
--@ error 42501
CREATE DATABASE dba_bad TEMPLATE shop;
--@ session from_tpl user=dba dbname=from_tpl
SELECT note, current_user FROM tpl_marker;
--@ disconnect from_tpl
--@ session main
--@ error 42809
DROP DATABASE plain_db;
ALTER DATABASE plain_db IS_TEMPLATE false;
DROP DATABASE plain_db;

-- CONNECT privilege.
REVOKE CONNECT ON DATABASE latin1_db FROM PUBLIC;
--@ session latin_reader user=reader dbname=latin1_db
SELECT current_database();
--@ session main
GRANT CONNECT ON DATABASE latin1_db TO reader;
--@ session latin_reader
SELECT w FROM words ORDER BY w;
--@ disconnect latin_reader
--@ disconnect s_latin

-- Dropping databases.
--@ session main
--@ error 55006
DROP DATABASE shop_copy;
--@ error 55006
DROP DATABASE postgres;
DROP DATABASE IF EXISTS no_such_db;
--@ error 3D000
DROP DATABASE no_such_db;
--@ session dba
--@ error 42501
DROP DATABASE shop;
DROP DATABASE dba_db;
--@ session main
DROP DATABASE shop_copy WITH (FORCE);
-- The session that was in it finds its connection gone, then the
-- database itself.
--@ session copy1
--@ error 57P01
SELECT 1;
--@ session copy1
SELECT 1;
--@ session main
SELECT * FROM db_info ORDER BY datname;

-- ---------------------------------------------------------------------
-- Part two: tablespaces
-- ---------------------------------------------------------------------

COPY (SELECT 1) TO PROGRAM 'mkdir @RUN@/ts1 @RUN@/ts2 @RUN@/ts3 @RUN@/ts4 @RUN@/data/ts_inside';

--@ error 58P01
CREATE TABLESPACE ts_missing LOCATION '@RUN@/no_such_dir';
--@ error 42P17
CREATE TABLESPACE ts_relative LOCATION 'relative/dir';
--@ error 42939
CREATE TABLESPACE pg_mine LOCATION '@RUN@/ts1';
--@ error 22023
CREATE TABLESPACE ts_bad LOCATION '@RUN@/ts1' WITH (bogus = 1);
BEGIN;
--@ error 25001
CREATE TABLESPACE ts_tx LOCATION '@RUN@/ts1';
ROLLBACK;

CREATE TABLESPACE fast OWNER dba LOCATION '@RUN@/ts1'
    WITH (seq_page_cost = 0.5, random_page_cost = 1.1, effective_io_concurrency = 4);
--@ error 55006
CREATE TABLESPACE fast_again LOCATION '@RUN@/ts1';
--@ error 42710
CREATE TABLESPACE fast LOCATION '@RUN@/ts2';
CREATE TABLESPACE slow LOCATION '@RUN@/ts2' WITH (random_page_cost = 8);
CREATE TABLESPACE archive LOCATION '@RUN@/ts3';
CREATE TABLESPACE spare LOCATION '@RUN@/ts4';
CREATE TABLESPACE inside LOCATION '@RUN@/data/ts_inside';

SELECT spcname, pg_get_userbyid(spcowner) AS owner, spcacl, spcoptions,
       pg_tablespace_location(oid), oid
FROM pg_tablespace ORDER BY oid;

-- Tables, indexes and a materialized view placed explicitly.
CREATE TABLE readings (
    id      int PRIMARY KEY USING INDEX TABLESPACE fast,
    sensor  int NOT NULL,
    value   numeric(10,2) NOT NULL
) TABLESPACE fast;
INSERT INTO readings
SELECT g, g % 17, round((g * 7919 % 10000) / 100.0, 2) FROM generate_series(1, 5000) g;
CREATE INDEX readings_sensor_idx ON readings (sensor, value) TABLESPACE slow;
CREATE MATERIALIZED VIEW sensor_totals TABLESPACE archive AS
SELECT sensor, count(*) AS n, sum(value) AS total FROM readings GROUP BY sensor;
ANALYZE readings;

SELECT c.relname, c.relkind, c.reltablespace, coalesce(t.spcname, '(database default)')
FROM pg_class c LEFT JOIN pg_tablespace t ON t.oid = c.reltablespace
WHERE c.oid >= 16384 AND c.relkind IN ('r', 'i', 'm', 'p', 'I')
ORDER BY c.relname;
SELECT pg_relation_filepath('readings'), pg_relation_filepath('readings_sensor_idx'),
       pg_relation_filepath('sensor_totals'), pg_relation_filepath('db_info');
SELECT sensor, n, total FROM sensor_totals ORDER BY sensor;

-- The tablespace's page costs reach the planner.
EXPLAIN SELECT * FROM readings WHERE sensor = 3;
EXPLAIN SELECT * FROM readings WHERE id BETWEEN 10 AND 20;
SELECT count(*), sum(value), min(id), max(id) FROM readings;

-- default_tablespace and temp_tablespaces.
SET default_tablespace = slow;
CREATE TABLE by_default (k int PRIMARY KEY, v text);
INSERT INTO by_default SELECT g, 'v' || g FROM generate_series(1, 300) g;
SET default_tablespace = '';
SET temp_tablespaces = archive;
CREATE TEMP TABLE scratch AS SELECT g AS n FROM generate_series(1, 100) g;
SELECT t.spcname, regexp_replace(pg_relation_filepath('scratch'), '/t[0-9]+_', '/tN_')
FROM pg_class c JOIN pg_tablespace t ON t.oid = c.reltablespace WHERE c.relname = 'scratch';
RESET temp_tablespaces;
--@ error 22023
SET default_tablespace = no_such_ts;
SELECT c.relname, t.spcname FROM pg_class c JOIN pg_tablespace t ON t.oid = c.reltablespace
WHERE c.relname LIKE 'by_default%' ORDER BY 1;

-- Partitioned tables: the parent's tablespace is the default of new
-- partitions; each partition may live elsewhere.
--@ error 0A000
CREATE TABLE events_bad (day date, n int) PARTITION BY RANGE (day) TABLESPACE pg_default;
CREATE TABLE events (day date NOT NULL, n int NOT NULL) PARTITION BY RANGE (day) TABLESPACE slow;
CREATE TABLE events_jan PARTITION OF events FOR VALUES FROM ('2025-01-01') TO ('2025-02-01');
CREATE TABLE events_feb PARTITION OF events FOR VALUES FROM ('2025-02-01') TO ('2025-03-01')
    TABLESPACE fast;
CREATE TABLE events_mar PARTITION OF events FOR VALUES FROM ('2025-03-01') TO ('2025-04-01')
    TABLESPACE pg_default;
ALTER TABLE events SET TABLESPACE archive;
CREATE TABLE events_apr PARTITION OF events FOR VALUES FROM ('2025-04-01') TO ('2025-05-01');
INSERT INTO events SELECT date '2025-01-01' + g % 120, g FROM generate_series(1, 2000) g;
SELECT tableoid::regclass, count(*), sum(n), min(day), max(day) FROM events GROUP BY 1 ORDER BY 1;
SELECT c.relname, c.relkind, coalesce(t.spcname, '(database default)')
FROM pg_class c LEFT JOIN pg_tablespace t ON t.oid = c.reltablespace
WHERE c.relname LIKE 'events%' ORDER BY 1;

-- Privileges.
GRANT CREATE ON SCHEMA public TO app;
GRANT CREATE ON TABLESPACE fast TO app;
--@ session app
CREATE TABLE app_fast (id int) TABLESPACE fast;
INSERT INTO app_fast SELECT generate_series(1, 10);
--@ error 42501
CREATE TABLE app_slow (id int) TABLESPACE slow;
SET default_tablespace = slow;
--@ error 42501
CREATE TABLE app_slow (id int);
RESET default_tablespace;
--@ error 42501
ALTER TABLESPACE fast RENAME TO quick;
--@ session main
SELECT spcname, spcacl FROM pg_tablespace WHERE spcname = 'fast';

-- Moving tables, indexes and materialized views.
ALTER TABLE readings SET TABLESPACE spare;
SELECT count(*), sum(value), sum(id * sensor) FROM readings;
ALTER INDEX readings_sensor_idx SET TABLESPACE fast;
ALTER MATERIALIZED VIEW sensor_totals SET TABLESPACE pg_default;
SELECT sensor, n, total FROM sensor_totals WHERE sensor < 5 ORDER BY sensor;
SELECT id, sensor, value FROM readings WHERE sensor = 3 AND value > 90 ORDER BY id;
ALTER TABLE ALL IN TABLESPACE slow SET TABLESPACE archive;
ALTER INDEX ALL IN TABLESPACE slow SET TABLESPACE archive;
ALTER TABLE ALL IN TABLESPACE slow SET TABLESPACE archive;
ALTER TABLE ALL IN TABLESPACE spare OWNED BY app SET TABLESPACE archive;
ALTER TABLE ALL IN TABLESPACE spare OWNED BY postgres SET TABLESPACE fast NOWAIT;
SELECT c.relname, c.relkind, coalesce(t.spcname, '(database default)'),
       regexp_replace(pg_relation_filepath(c.oid), '^pg_tblspc/[0-9]+/', 'pg_tblspc/N/')
FROM pg_class c LEFT JOIN pg_tablespace t ON t.oid = c.reltablespace
WHERE c.oid >= 16384 AND c.relkind IN ('r', 'i', 'm') AND c.relpersistence <> 't'
ORDER BY c.relname;
SELECT count(*), sum(value), sum(id * sensor) FROM readings;
SELECT k, v FROM by_default WHERE k % 100 = 0 ORDER BY k;

-- A database in a tablespace, and moving it.
CREATE DATABASE ts_db TABLESPACE slow;
--@ session tsdb dbname=ts_db
CREATE TABLE notes (id int PRIMARY KEY, body text NOT NULL);
INSERT INTO notes SELECT g, repeat('n', g % 40) FROM generate_series(1, 1000) g;
CREATE TABLE extra (x int) TABLESPACE fast;
SELECT c.relname, c.reltablespace FROM pg_class c
WHERE c.relname IN ('notes', 'notes_pkey', 'extra') ORDER BY 1;
--@ session main
SELECT d.datname FROM pg_database d
WHERE d.oid IN (SELECT pg_tablespace_databases(t.oid) FROM pg_tablespace t WHERE t.spcname = 'slow')
ORDER BY 1;
SELECT t.spcname, d.datname FROM pg_tablespace t
CROSS JOIN LATERAL pg_tablespace_databases(t.oid) AS db(oid)
JOIN pg_database d ON d.oid = db.oid
ORDER BY 1, 2;
--@ error 55006
ALTER DATABASE ts_db SET TABLESPACE fast;
--@ disconnect tsdb
--@ error 55000
ALTER DATABASE ts_db SET TABLESPACE fast;
--@ session tsdb
ALTER TABLE extra SET TABLESPACE slow;
SELECT c.relname, c.reltablespace FROM pg_class c WHERE c.relname = 'extra';
--@ disconnect tsdb
--@ session main
ALTER DATABASE ts_db SET TABLESPACE fast;
SELECT datname, spcname FROM db_info WHERE datname = 'ts_db';
--@ session tsdb
SELECT count(*), sum(length(body)), max(id) FROM notes;
SELECT regexp_replace(pg_relation_filepath('notes'), '^pg_tblspc/[0-9]+/', 'pg_tblspc/N/');
SELECT (SELECT spcname FROM pg_tablespace t JOIN pg_database d ON d.dattablespace = t.oid
        WHERE d.datname = current_database());
--@ disconnect tsdb

-- Changing tablespaces.
--@ session main
ALTER TABLESPACE slow RENAME TO slower;
--@ error 42939
ALTER TABLESPACE fast RENAME TO pg_fast;
ALTER TABLESPACE slower OWNER TO dba;
ALTER TABLESPACE fast SET (random_page_cost = 1.5, seq_page_cost = 0.25);
ALTER TABLESPACE fast RESET (effective_io_concurrency);
--@ error 22023
ALTER TABLESPACE fast SET (no_such_option = 1);
SELECT spcname, pg_get_userbyid(spcowner), spcoptions FROM pg_tablespace ORDER BY oid;
EXPLAIN SELECT * FROM readings WHERE sensor = 3;
COMMENT ON TABLESPACE archive IS 'cold storage';
SELECT spcname, shobj_description(oid, 'pg_tablespace') FROM pg_tablespace ORDER BY oid;

-- Dropping tablespaces.
--@ error 2BP01
DROP TABLESPACE archive;
--@ error 55000
DROP TABLESPACE fast;
--@ error 42501
DROP TABLESPACE pg_default;
DROP TABLESPACE inside;
DROP TABLESPACE spare;
DROP TABLESPACE IF EXISTS spare;
SELECT spcname FROM pg_tablespace ORDER BY oid;

-- A clean restart.
--@ restart fast
SELECT count(*), sum(value), sum(id * sensor) FROM readings;
SELECT tableoid::regclass, count(*), sum(n) FROM events GROUP BY 1 ORDER BY 1;
SELECT spcname, pg_tablespace_location(oid), spcoptions FROM pg_tablespace ORDER BY oid;
SELECT * FROM db_info ORDER BY datname;
--@ session tsdb
SELECT count(*), sum(length(body)) FROM notes;
INSERT INTO notes VALUES (1001, 'after the restart');
--@ session shop_app
SELECT count(*), sum(price) FROM items;
UPDATE items SET price = price + 1 WHERE id <= 10;
--@ session s_latin
SELECT w, ascii(w) FROM words ORDER BY w;
INSERT INTO words VALUES ('ñ');

-- More work in the tablespaces, a new database, then a crash.
--@ session main
CREATE DATABASE late_db OWNER app TABLESPACE archive;
--@ session late user=app dbname=late_db
CREATE TABLE late (id int, label text);
INSERT INTO late SELECT g, 'late ' || g FROM generate_series(1, 50) g;
--@ session main
INSERT INTO readings SELECT g, g % 17, g / 10.0 FROM generate_series(5001, 5500) g;
UPDATE by_default SET v = upper(v) WHERE k <= 50;
CREATE INDEX events_n_idx ON events (n) TABLESPACE fast;
CREATE TABLE crashes (n int PRIMARY KEY) TABLESPACE fast;
INSERT INTO crashes VALUES (1);
--@ restart immediate
SELECT * FROM crashes;
SELECT count(*), sum(value), max(id) FROM readings;
SELECT count(*) FILTER (WHERE v = upper(v)), count(*) FROM by_default;
SELECT c.relname, t.spcname FROM pg_class c JOIN pg_tablespace t ON t.oid = c.reltablespace
WHERE c.relname LIKE 'events%' ORDER BY 1;
SELECT n FROM events WHERE n BETWEEN 100 AND 105 ORDER BY n;
SELECT * FROM db_info ORDER BY datname;
--@ session late
SELECT count(*), min(label), max(id) FROM late;
SELECT regexp_replace(pg_relation_filepath('late'), '^pg_tblspc/[0-9]+/', 'pg_tblspc/N/');
--@ session tsdb
SELECT id, body FROM notes WHERE id > 998 ORDER BY id;
--@ session shop_app
SELECT id, price FROM items WHERE id <= 12 ORDER BY id;
--@ session s_latin
SELECT w FROM words ORDER BY w;
--@ disconnect late
--@ disconnect tsdb
--@ disconnect shop_app
--@ disconnect s_latin

-- Afterwards: what pg_dump of "postgres" shows uses these tablespaces.
--@ session main
DROP DATABASE late_db;
--@ error 2BP01
DROP TABLESPACE archive;
SELECT t.spcname, d.datname FROM pg_tablespace t
CROSS JOIN LATERAL pg_tablespace_databases(t.oid) AS db(oid)
JOIN pg_database d ON d.oid = db.oid
ORDER BY 1, 2;
SELECT c.relname, coalesce(t.spcname, '(database default)')
FROM pg_class c LEFT JOIN pg_tablespace t ON t.oid = c.reltablespace
WHERE c.oid >= 16384 AND c.relkind IN ('r', 'i', 'm', 'p', 'I')
ORDER BY c.relname;
