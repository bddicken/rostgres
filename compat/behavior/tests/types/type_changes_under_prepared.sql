-- Prepared statements and bound parameters while the types and operator
-- families they use are made, completed, changed and dropped, in this
-- session and in another one.  Binding a parameter looks up its type's
-- input function, sending a row its type's output function, building a
-- result or table descriptor the type's length, alignment, storage and
-- collation, and an index scan the strategy of its operator: all of it
-- must follow every catalog change at the moment the server takes notice
-- of it, never before and never after.

-- A shell type, used by the functions that will complete it, then
-- completed in place: the same OID, now 8 bytes by value where the shell
-- was 4.
CREATE TYPE money8;
CREATE FUNCTION money8_in(cstring) RETURNS money8 AS 'int8in' LANGUAGE internal STRICT IMMUTABLE;
CREATE FUNCTION money8_out(money8) RETURNS cstring AS 'int8out' LANGUAGE internal STRICT IMMUTABLE;
SELECT typname, typlen, typbyval, typalign, typstorage, typisdefined FROM pg_type WHERE typname = 'money8';
--@ error
SELECT NULL::money8;
CREATE TYPE money8 (internallength = 8, input = money8_in, output = money8_out,
                    alignment = double, passedbyvalue, storage = plain);
SELECT typname, typlen, typbyval, typalign, typstorage, typisdefined FROM pg_type WHERE typname = 'money8';
--@ bind 1234567890123
SELECT $1::money8 AS m;
CREATE TABLE wallet (id int PRIMARY KEY, m money8, note text COLLATE "C");
SELECT attname, attlen, attbyval, attalign, attstorage, attcollation::regcollation
FROM pg_attribute WHERE attrelid = 'wallet'::regclass AND attnum > 0 ORDER BY attnum;
--@ bind 1 9000000000000 first
INSERT INTO wallet VALUES ($1, $2, $3);
--@ bind 2 -17 second
INSERT INTO wallet VALUES ($1, $2, $3);
SELECT * FROM wallet ORDER BY id;
--@ binary
SELECT id, note FROM wallet ORDER BY id;

-- Domains: the base type and typmod are looked up through the domain on
-- every Describe; the domain changes under a prepared statement.
CREATE DOMAIN short_note AS varchar(5);
CREATE TABLE notes (id int PRIMARY KEY, n short_note);
--@ prepare put_note
INSERT INTO notes VALUES ($1, $2) RETURNING n;
--@ execute put_note 1 abc
--@ error 22001
--@ execute put_note 2 abcdefgh
ALTER DOMAIN short_note ADD CONSTRAINT not_x CHECK (VALUE <> 'x');
--@ error 23514
--@ execute put_note 3 x
--@ execute put_note 4 y
--@ prepare get_note
SELECT n, n::text AS t FROM notes WHERE id = $1;
--@ execute get_note 1
DROP TABLE notes;
DROP DOMAIN short_note;
CREATE DOMAIN short_note AS text COLLATE "C";
CREATE TABLE notes (id int PRIMARY KEY, n short_note);
--@ bind 5 'a longer note now'
INSERT INTO notes VALUES ($1, $2) RETURNING n;
SELECT attname, attlen, attstorage, attcollation::regcollation
FROM pg_attribute WHERE attrelid = 'notes'::regclass AND attnum > 0 ORDER BY attnum;
--@ error 0A000
--@ execute get_note 5
--@ close get_note
--@ prepare get_note
SELECT n, n::text AS t FROM notes WHERE id = $1;
--@ execute get_note 5

-- A type changed by another session: its storage is altered and a
-- prepared statement in this session builds a table with it afterwards.
CREATE TYPE vtext;
CREATE FUNCTION vtext_in(cstring) RETURNS vtext AS 'textin' LANGUAGE internal STRICT IMMUTABLE;
CREATE FUNCTION vtext_out(vtext) RETURNS cstring AS 'textout' LANGUAGE internal STRICT IMMUTABLE;
CREATE TYPE vtext (internallength = variable, input = vtext_in, output = vtext_out,
                   alignment = int4, storage = extended);
CREATE TABLE before_change (v vtext);
--@ bind 'stored before'
INSERT INTO before_change VALUES ($1);
--@ session other
ALTER TYPE vtext SET (storage = external);
CREATE DOMAIN shared_dom AS int CHECK (VALUE > 0);
--@ session main
CREATE TABLE after_change (v vtext, d shared_dom);
--@ bind 'stored after' 500
INSERT INTO after_change VALUES ($1, $2);
SELECT v FROM before_change UNION ALL SELECT v FROM after_change;
SELECT attrelid::regclass, attname, attlen, attbyval, attalign, attstorage
FROM pg_attribute WHERE attrelid IN ('before_change'::regclass, 'after_change'::regclass) AND attnum > 0
ORDER BY 1, attnum;
--@ bind 3
SELECT $1::shared_dom AS d;
--@ session other
ALTER DOMAIN shared_dom DROP CONSTRAINT shared_dom_check;
ALTER DOMAIN shared_dom ADD CONSTRAINT shared_dom_big CHECK (VALUE > 100);
--@ session main
--@ error 23514
--@ bind 3
SELECT $1::shared_dom AS d;
--@ bind 300
SELECT $1::shared_dom AS d;

-- An index scan's operator: the prepared statement runs, the operator
-- family loses and regains the operator in another session, and the
-- statement runs again each time.
CREATE TABLE points (id int8 PRIMARY KEY, label text);
INSERT INTO points SELECT g, 'p' || g FROM generate_series(1, 2000) g;
ANALYZE points;
--@ prepare one_point
SELECT label FROM points WHERE id = $1;
--@ execute one_point 1234
--@ execute one_point 2001
SET enable_seqscan = off;
--@ prepare range_points
SELECT count(*) FROM points WHERE id > $1 AND id <= $2;
--@ execute range_points 10 20
--@ session other
CREATE OPERATOR FAMILY extra_int_ops USING btree;
ALTER OPERATOR FAMILY extra_int_ops USING btree ADD
  OPERATOR 1 < (int8, int8), OPERATOR 3 = (int8, int8), FUNCTION 1 btint8cmp(int8, int8);
ALTER OPERATOR FAMILY extra_int_ops USING btree DROP OPERATOR 1 (int8, int8);
DROP OPERATOR FAMILY extra_int_ops USING btree;
--@ session main
--@ execute range_points 1990 3000
--@ execute one_point 7
RESET enable_seqscan;

-- Descending and nulls in indexes on int4, int8 and oid: the binary
-- search of every page compares the first key inline.
CREATE TABLE keyed (a int4, b int8, c oid, d text);
INSERT INTO keyed SELECT CASE WHEN g % 97 = 0 THEN NULL ELSE (g * 7919) % 5003 END,
       (g::int8 * 104729) % 100003 - 50000, (g * 31) % 4001, 'r' || g
FROM generate_series(1, 6000) g;
CREATE INDEX keyed_a_desc ON keyed (a DESC NULLS LAST, b);
CREATE INDEX keyed_b ON keyed (b) INCLUDE (d);
CREATE INDEX keyed_c ON keyed (c);
CREATE INDEX keyed_ab ON keyed (a, b);
ANALYZE keyed;
SET enable_seqscan = off;
SET enable_bitmapscan = off;
--@ prepare by_a
SELECT count(*), min(b), max(b) FROM keyed WHERE a = $1;
--@ execute by_a 17
--@ execute by_a 0
--@ execute by_a 5002
--@ execute by_a -1
SELECT a, b FROM keyed WHERE a < 40 ORDER BY a DESC NULLS LAST, b LIMIT 12;
SELECT a, b FROM keyed WHERE a > 4990 ORDER BY a DESC NULLS LAST, b LIMIT 12;
SELECT count(*) FROM keyed WHERE a IS NULL;
SELECT a, b FROM keyed WHERE a IS NULL ORDER BY a DESC NULLS LAST, b LIMIT 5;
--@ bind -49999
SELECT b, d FROM keyed WHERE b >= $1 ORDER BY b LIMIT 5;
--@ bind 49990
SELECT b, d FROM keyed WHERE b > $1 ORDER BY b;
SELECT b, d FROM keyed WHERE b < -49995 ORDER BY b DESC;
SELECT c, count(*) FROM keyed WHERE c BETWEEN 4000 AND 4000 GROUP BY c;
SELECT c, count(*) FROM keyed WHERE c IN (0, 1, 31, 4000, 4001) GROUP BY c ORDER BY c;
SELECT a, b FROM keyed WHERE a = 100 AND b > 0 ORDER BY a, b;
SELECT count(*) FROM keyed WHERE (a, b) > (2500, 0) AND a < 2510;
-- many duplicates: posting lists, and equal first keys decided by later ones
INSERT INTO keyed SELECT 7, g, 7, 'dup' || g FROM generate_series(1, 3000) g;
SELECT count(*), min(b), max(b) FROM keyed WHERE a = 7;
SELECT count(*) FROM keyed WHERE a = 7 AND b BETWEEN 100 AND 200;
SELECT count(*) FROM keyed WHERE c = 7;
DELETE FROM keyed WHERE a = 7 AND b % 3 = 0;
VACUUM keyed;
SELECT count(*), min(b), max(b) FROM keyed WHERE a = 7;
RESET enable_seqscan;
RESET enable_bitmapscan;

DROP TABLE wallet, notes, before_change, after_change, points;
DROP TYPE money8 CASCADE;
DROP TYPE vtext CASCADE;
