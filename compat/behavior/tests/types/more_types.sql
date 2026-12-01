-- The built-in types and behaviours that values_in_tables.sql, geometric.sql
-- and full_text_search.sql leave thin: object identifier aliases, pg_lsn,
-- xid/xid8/cid/tid, snapshots, oidvector and int2vector, "char" and name,
-- bit strings, money, interval and the date/time corner cases, numeric,
-- float, integer overflow, uuid versions, enums, arrays, composites, and
-- ranges and multiranges.  Malformed input goes both through real errors
-- and through pg_input_error_info, which reports the same message, detail,
-- hint and code without raising them.

-- Objects with awkward names for the OID alias types to name.
CREATE SCHEMA "My Schema";
CREATE SCHEMA plain;
CREATE TABLE "My Schema"."Odd Table" (id int);
CREATE TABLE plain.items (id int);
CREATE TABLE items (id int);
CREATE FUNCTION plain.f(int) RETURNS int LANGUAGE sql IMMUTABLE RETURN $1 + 1;
CREATE FUNCTION plain.f(int, text) RETURNS text LANGUAGE sql IMMUTABLE RETURN $2 || $1;
CREATE FUNCTION "My Schema"."Odd Func"(double precision[]) RETURNS int LANGUAGE sql IMMUTABLE RETURN cardinality($1);
CREATE FUNCTION plain.fold(text, text) RETURNS boolean LANGUAGE sql IMMUTABLE RETURN lower($1) = lower($2);
CREATE OPERATOR plain.=~= (LEFTARG = text, RIGHTARG = text, FUNCTION = plain.fold);
CREATE TYPE "My Schema"."Odd Type" AS (a int, b text);
CREATE ROLE "Odd Role";
CREATE ROLE plain_role;
CREATE COLLATION plain.ci (provider = icu, locale = 'und-u-ks-level2', deterministic = false);
CREATE TEXT SEARCH CONFIGURATION plain.cfg (COPY = simple);
CREATE TEXT SEARCH DICTIONARY plain.dict (TEMPLATE = pg_catalog.simple);

SELECT 'items'::regclass, 'plain.items'::regclass, '"My Schema"."Odd Table"'::regclass, 'pg_catalog.pg_class'::regclass,
       'pg_class'::regclass::oid, 'plain.items'::regclass::oid > 16384, 'plain.f(int)'::regprocedure,
       'plain.f(integer, text)'::regprocedure, '"My Schema"."Odd Func"(float8[])'::regprocedure, 'now'::regproc,
       'int4pl'::regproc, '||(text,text)'::regoperator, 'plain.=~=(text,text)'::regoperator, '||/'::regoper,
       'int'::regtype, 'character varying(10)'::regtype, 'double precision[]'::regtype, '"My Schema"."Odd Type"'::regtype,
       'timestamp(3) with time zone'::regtype, 'postgres'::regrole, '"Odd Role"'::regrole, '"My Schema"'::regnamespace,
       'plain'::regnamespace, 'english'::regconfig, 'plain.cfg'::regconfig, 'simple'::regdictionary, 'plain.dict'::regdictionary,
       '"C"'::regcollation, '"und-x-icu"'::regcollation, 'plain.ci'::regcollation;

-- Names print schema-qualified only when the search path does not find them.
SET search_path = plain, public, "My Schema";
SELECT 'items'::regclass, 'public.items'::regclass, '"Odd Table"'::regclass, 'f(int)'::regprocedure, 'fold'::regproc,
       '=~='::regoper, '"Odd Type"'::regtype, 'ci'::regcollation, 'cfg'::regconfig, 'dict'::regdictionary, 'abc' =~= 'ABC',
       'public.items'::regclass::text, 'plain.items'::regclass::text;
RESET search_path;

SELECT to_regclass('items'), to_regclass('nope'), to_regclass('plain.nope'), to_regclass('nope.items'),
       to_regproc('plain.f'), to_regproc('plain.fold'), to_regprocedure('plain.f(int)'), to_regprocedure('plain.f(bigint)'),
       to_regoper('+'), to_regoper('plain.=~='), to_regoperator('+(int4,int4)'), to_regoperator('+(int4,text)'),
       to_regtype('int[]'), to_regtype('nope'), to_regtypemod('varchar(12)'), to_regtypemod('numeric(10,3)'),
       to_regtypemod('timestamp(2)'), to_regrole('"Odd Role"'), to_regrole('nobody'), to_regnamespace('plain'),
       to_regnamespace('nope'), to_regcollation('"C"'), to_regcollation('nope');

SELECT format_type('int'::regtype, NULL), format_type('varchar'::regtype, to_regtypemod('varchar(12)')),
       format_type('numeric'::regtype, to_regtypemod('numeric(10,3)')), format_type('"My Schema"."Odd Type"'::regtype, NULL),
       format_type(0, NULL), format_type(999999, NULL), 0::regclass, 0::regtype, '-'::regproc, '-'::regclass, 999999::regclass,
       999999::regtype, 999999::regrole, 1::regnamespace;

SELECT v, t, (pg_input_error_info(v, t)).*, pg_input_is_valid(v, t)
FROM (VALUES ('nope', 'regclass'), ('nope.items', 'regclass'), ('"unterminated', 'regclass'), ('Odd Table', 'regclass'),
             ('plain.f', 'regproc'), ('plain.f(bigint)', 'regprocedure'), ('plain.f(int', 'regprocedure'), ('+', 'regoper'),
             ('+(int4)', 'regoperator'), ('nope', 'regtype'), ('nobody', 'regrole'), ('nope', 'regnamespace'),
             ('nope', 'regcollation'), ('nope', 'regconfig'), ('nope', 'regdictionary'), ('99999999999', 'regclass')) t(v, t)
ORDER BY t, v;

--@ error 42P01
SELECT 'nope'::regclass;

--@ error 42P02
SELECT '+(int4)'::regoperator;

--@ error 42601
SELECT 'int4 int4'::regtype;

-- Stored references follow renames; a dropped object shows its number.
CREATE TABLE refs (id int PRIMARY KEY, c regclass, p regprocedure, t regtype, r regrole, n regnamespace, o regoperator);
INSERT INTO refs VALUES
    (1, 'plain.items', 'plain.f(int)', '"My Schema"."Odd Type"', '"Odd Role"', 'plain', 'plain.=~=(text,text)'),
    (2, '"My Schema"."Odd Table"', '"My Schema"."Odd Func"(float8[])', 'int8', 'plain_role', '"My Schema"', '+(int4,int4)');
SELECT * FROM refs ORDER BY id;

ALTER TABLE plain.items RENAME TO "Renamed Items";
ALTER FUNCTION plain.f(int) RENAME TO g;
ALTER TYPE "My Schema"."Odd Type" RENAME TO "Even Type";
ALTER ROLE "Odd Role" RENAME TO "Even Role";
ALTER SCHEMA plain RENAME TO plainer;
SELECT * FROM refs ORDER BY id;

DROP TABLE "My Schema"."Odd Table";
DROP FUNCTION "My Schema"."Odd Func"(float8[]);
DROP ROLE plain_role;
SELECT id, c, p, r, c::oid = (SELECT c::oid FROM refs WHERE id = 2), c::text ~ '^[0-9]+$' FROM refs ORDER BY id;

--@ binary
SELECT * FROM refs ORDER BY id;

--@ bind 'plainer."Renamed Items"' plainer.g(int) 'int[]'
SELECT $1::regclass, $2::regprocedure, $3::regtype, $1::regclass::oid = 'plainer."Renamed Items"'::regclass::oid;

-- pg_lsn arithmetic.
SELECT l, CASE WHEN l < 'FFFFFFFF/0' THEN l + 16 END, CASE WHEN l > '0/0' THEN l - 1 END, l - '0/0',
       CASE WHEN l < 'FFFFFFFE/0' THEN l + 4294967296 END, l - l, l > '0/FFFFFFFF', l::text::pg_lsn = l, pg_lsn(l - '0/0'),
       l + 0.5, l - '1/0'
FROM (VALUES ('0/0'::pg_lsn), ('0/1'), ('16/B374D848'), ('FFFFFFFF/FFFFFFF0'), ('1/0')) t(l) ORDER BY l;

SELECT max(l), min(l), '1/0'::pg_lsn - '0/FFFFFFFF', pg_lsn(18446744073709551615::numeric), '1/0'::pg_lsn BETWEEN '0/A' AND '2/0',
       (pg_input_error_info('G/0', 'pg_lsn')).message, (pg_input_error_info('1/2/3', 'pg_lsn')).message,
       pg_input_is_valid('100000000/0', 'pg_lsn'), pg_input_is_valid(' 1/0', 'pg_lsn')
FROM (VALUES ('0/A'::pg_lsn), ('1/0'), ('0/FFFFFFFF')) t(l);

--@ error 22023
SELECT 'FFFFFFFF/FFFFFFFF'::pg_lsn + 1;

-- xid, xid8, cid, tid.
SELECT '42'::xid, '4294967295'::xid, '-1'::xid, '0x10'::xid, '42'::xid = '42'::xid, '42'::xid <> '42'::xid8::xid,
       '18446744073709551615'::xid8, '4294967296'::xid8::xid, '42'::xid8 < '43'::xid8, xid8 '5' >= xid8 '5',
       '7'::cid, '7'::cid = '7'::cid, '(0,1)'::tid, '(4294967295,65535)'::tid, '(1,2)'::tid < '(2,1)'::tid,
       '(1,2)'::tid = '(1,2)'::tid, '(-1,1)'::tid;

SELECT x, x8, t FROM (VALUES ('10'::xid, '10'::xid8, '(0,1)'::tid), ('3', '4294967306', '(10,1)'), ('4294967295', '0', '(2,65535)'),
       ('1', '18446744073709551615', '(0,0)')) v(x, x8, t) ORDER BY x8;

SELECT t, count(*), max(t), min(t), max(x8), min(x8)
FROM (VALUES ('(0,1)'::tid, '9'::xid8), ('(0,1)', '10'), ('(1,0)', '100000000000')) v(t, x8) GROUP BY t ORDER BY t;

SELECT v, t, (pg_input_error_info(v, t)).*
FROM (VALUES ('4294967296', 'xid'), ('x12', 'xid'), ('18446744073709551616', 'xid8'), ('-1', 'xid8'), ('(1,2', 'tid'),
             ('(1,65536)', 'tid'), ('(4294967296,1)', 'tid'), ('1,2', 'tid'), ('99999999999', 'cid')) t(v, t)
ORDER BY t, v;

--@ error 42883
SELECT '1'::xid < '2'::xid;

-- Snapshots, from literals.
SELECT s, pg_snapshot_xmin(s), pg_snapshot_xmax(s), (SELECT array_agg(x ORDER BY x) FROM pg_snapshot_xip(s) x),
       pg_visible_in_snapshot('9', s), pg_visible_in_snapshot('10', s), pg_visible_in_snapshot('12', s),
       pg_visible_in_snapshot('13', s), pg_visible_in_snapshot('25', s), s::text::pg_snapshot::text = s::text
FROM (VALUES ('10:20:10,12,15'::pg_snapshot), ('10:10:'), ('1:100:'), ('10:30:12,14,16,28')) t(s)
ORDER BY s::text;

SELECT '10:20:10,14,15'::txid_snapshot, txid_snapshot_xmin('10:20:10,14,15'), txid_snapshot_xmax('10:20:10,14,15'),
       txid_visible_in_snapshot(14, '10:20:10,14,15'), txid_visible_in_snapshot(13, '10:20:10,14,15'),
       (SELECT array_agg(x) FROM txid_snapshot_xip('10:20:10,14,15') x);

SELECT v, pg_input_is_valid(v, 'pg_snapshot'), (pg_input_error_info(v, 'pg_snapshot')).message
FROM (VALUES ('20:10:'), ('10:20:15,12'), ('10:20:5'), ('10:20:25'), ('10:20:12,12'), ('a:b:'), ('10:20'), ('0:10:'),
             ('10:20:12,'), ('10:20:12 ')) t(v) ORDER BY v;

-- oidvector and int2vector.
SELECT '1 2 3'::oidvector, ' 23  25 '::oidvector, ''::oidvector, '1 2 3'::int2vector, '-1 0 32767'::int2vector,
       ('1 2 3'::oidvector)[1], ('7 8 9'::int2vector)[0], '1 2 3'::oidvector = '1 2 3'::oidvector,
       '1 2 3'::oidvector < '1 2 4'::oidvector, '1 2'::oidvector < '1 2 0'::oidvector, '4 5'::int2vector::int2[],
       array_length('4 5 6'::oidvector::oid[], 1), (pg_input_error_info('1 x', 'oidvector')).message,
       (pg_input_error_info('1 70000', 'int2vector')).message, (pg_input_error_info('4294967296', 'oidvector')).sql_error_code;

SELECT indexrelid::regclass, indkey, indclass, indkey::int2[], (SELECT opcname FROM pg_opclass WHERE oid = indclass[0])
FROM pg_index WHERE indrelid = 'refs'::regclass;

SELECT proname, proargtypes, proargtypes::regtype[] FROM pg_proc WHERE proname IN ('g', 'fold') ORDER BY proname;

-- "char" and name.
SELECT 'abc'::"char", ''::"char", 'A'::"char" < 'a'::"char", 65::"char", 'A'::"char"::int, '\001'::"char",
       'é'::"char"::int, ('é'::"char")::text, 127::"char", (-128)::"char", (-128)::"char"::text, (-1)::"char"::int,
       E'\\377'::"char", E'\\377'::"char"::int, 'z'::"char"::text || '!';

SELECT c AS ch, c::int, ascii(c::text) FROM (VALUES ('a'::"char"), ('B'), ('\200'), (''), ('~'), ('\377')) t(c) ORDER BY 1;

SELECT repeat('n', 70)::name, length(repeat('n', 70)::name), repeat('é', 40)::name, octet_length(repeat('é', 40)::name),
       'B'::name < 'a'::name, 'abc'::name || 'def', 'x'::name = 'x'::text, 'Ab'::name LIKE 'A%', upper('ab'::name),
       '  spaced  '::name, length('  spaced  '::name);

--@ error 22003
SELECT 128::"char";

-- Bit strings in depth.
CREATE TABLE bits (id int PRIMARY KEY, b8 bit(8), b20 bit(20), v varbit, v12 varbit(12));
INSERT INTO bits
SELECT g, g::bit(8), (g * 2654435761 % 1048576)::bit(20), substring((g * 40503)::bit(32) FROM 1 + g % 7 FOR g % 25),
       substring((g * 97)::bit(16) FROM 5 FOR g % 13)
FROM generate_series(0, 255) g;

SELECT id, b8, b20, v, v12, length(v), bit_length(v), octet_length(b20), bit_count(b20), b8 << 3, b8 >> 9, v << 1, v >> 2,
       ~v, v || b8, b8::int, b20::int, b20::bigint, b8 & B'10101010', b8 | B'00001111', b8 # B'11111111',
       substring(b20 FROM 5 FOR 6), substring(v FROM -2 FOR 5), position(B'11' IN b20), overlay(b20 PLACING B'0000' FROM 3),
       get_bit(b20, 0), set_bit(b20, 19, 1), b20::bit(4), b20::bit(24), v::bit(6), v12::varbit(3)
FROM bits WHERE id % 23 = 0 OR id IN (1, 254, 255) ORDER BY id;

SELECT v, count(*) FROM bits GROUP BY v ORDER BY v LIMIT 15;

SELECT bit_and(b8), bit_or(b8), bit_xor(b8), bit_and(b20), bit_or(b20), bit_xor(b20), bit_or(v12::bit(12)), count(DISTINCT v)
FROM bits;

SELECT a, b, a = b, a < b, a > b, bitcmp(a, b), a || b
FROM (VALUES (B'1', B'10'), (B'10', B'1'), (B'', B'0'), (B'0', B'00'), (B'101', B'101'), (B'0111', B'1')) t(a, b)
ORDER BY a, b;

SELECT X'1F'::bit(8), X'1F'::varbit, X'ABCDEF', B'1010'::bit(8), B'10101010'::bit(4), 5::bit(3), (-5)::bit(8),
       (-1)::bit(64)::bigint, 300::bit(8)::int, B'11111111111111111111111111111111'::int,
       B'1111111111111111111111111111111111111111111111111111111111111111'::bigint, '1101'::varbit(10)::text,
       B'1'::bit(1) = B'1'::varbit, B'101'::varbit(3) = B'101', 'x0F'::bit(8), 'b0101'::varbit;

SELECT v, t, (pg_input_error_info(v, t)).*
FROM (VALUES ('10201', 'varbit'), ('x1G', 'varbit'), ('101', 'bit(2)'), ('1', 'bit(8)'), ('1111111111111', 'varbit(12)'),
             ('b', 'varbit'), ('x', 'bit')) t(v, t)
ORDER BY t, v;

--@ error 22026
SELECT B'1010' & B'10';

--@ error 22026
INSERT INTO bits (id, b8) VALUES (1000, B'1');

--@ error 22011
SELECT substring(B'1010' FROM 2 FOR -1);

-- money under lc_monetary = 'C'.
SET lc_monetary = 'C';
SELECT m, m * 2, m / 3, m * 1.5::float8, m / 0.5::float4, m + '0.01', m - '0.01', m::numeric, m / '2.00'::money,
       m < '0', cash_words(m), m::text
FROM (VALUES ('12.345'::money), ('12.344'), ('-1.00'), ('$1,234.56'), ('(5.00)'), ('0'), ('30000000000000000.01'),
             ('-30000000000000000.02')) t(m)
ORDER BY 1;

SELECT 10::money, 10.555::numeric::money, 1e15::bigint::money, ' $ 3.50 '::money, '-$3'::money,
       sum(x), avg(x::numeric), max(x), min(x), cash_cmp('1', '2'), cashlarger('1', '2'), cashsmaller('1', '2')
FROM (VALUES ('1.10'::money), ('2.20'), ('3.30')) t(x);

SELECT x, x::money, x::money::numeric = round(x, 2) FROM (VALUES (0.005), (0.015), (-0.005), (2.675), (1e-3)) t(x) ORDER BY 1;

SELECT v, (pg_input_error_info(v, 'money')).*
FROM (VALUES ('1.2.3'), ('1.1e2'), ('99999999999999999999'), ('$-'), ('12abc'), ('-92233720368547758.09')) t(v) ORDER BY v;

--@ error 22003
SELECT '92233720368547758.07'::money + '0.01';

--@ error 22012
SELECT '1'::money / '0'::money;

RESET lc_monetary;

-- Interval input in every syntax, and output in every style.
CREATE TABLE ivals (id int PRIMARY KEY, src text, i interval);
INSERT INTO ivals VALUES
    (1, '1 year 2 months 3 days 04:05:06.789', NULL), (2, 'P1Y2M3DT4H5M6S', NULL), (3, 'P0001-02-03T04:05:06', NULL),
    (4, 'P1Y2M3DT4H5M6.789S', NULL), (5, 'PT36H', NULL), (6, 'P2W', NULL), (7, 'P0.5Y', NULL), (8, 'PT1.5M', NULL),
    (9, '1-2', NULL), (10, '3 4:05:06', NULL), (11, '-1-2 +3 -4:05:06', NULL), (12, '@ 1 year 2 mons ago', NULL),
    (13, '-1 day +2 hours', NULL), (14, '1 week', NULL), (15, '1.5 years', NULL), (16, '0.5 months', NULL),
    (17, '1 day 25:00:00', NULL), (18, '2 decades 3 centuries 1 millennium', NULL), (19, '1.75 days', NULL),
    (20, '3 hours 61 minutes 3601 seconds', NULL), (21, '10:20', NULL), (22, '10:20:30.123456789', NULL),
    (23, '-00:00:01', NULL), (24, '178000000 years', NULL), (25, '-178000000 years', NULL), (26, 'infinity', NULL),
    (27, '-infinity', NULL), (28, '1 mon -1 day', NULL), (29, '0', NULL), (30, 'P-1Y-2M3DT-4H', NULL),
    (31, '1 microsecond', NULL), (32, '2147483647 days 2147483647 months', NULL), (33, '35 days 25 hours', NULL),
    (34, '@ 2 minutes 30.5 secs', NULL), (35, 'P1DT0.000001S', NULL), (36, 'P1Y2M3DT', NULL), (37, '- 1 day', NULL);
UPDATE ivals SET i = src::interval;

SELECT id, src, i FROM ivals ORDER BY id;

SET IntervalStyle = postgres_verbose;
SELECT id, i FROM ivals WHERE id IN (1, 4, 11, 13, 17, 23, 26, 28, 30, 31) ORDER BY id;
SET IntervalStyle = sql_standard;
SELECT id, i FROM ivals WHERE id IN (1, 4, 9, 10, 11, 13, 17, 23, 26, 28, 30, 31) ORDER BY id;
SET IntervalStyle = iso_8601;
SELECT id, i FROM ivals WHERE id IN (1, 4, 11, 13, 17, 23, 26, 28, 29, 30, 31) ORDER BY id;
RESET IntervalStyle;

--@ binary
SELECT id, i FROM ivals WHERE id % 5 = 0 ORDER BY id;

SELECT id, i, justify_days(i), justify_hours(i), justify_interval(i), i * 2, i / 3, -i, i * 0.5
FROM ivals WHERE id NOT IN (24, 25, 26, 27, 32) ORDER BY id;

SELECT id, extract(epoch FROM i), extract(millennium FROM i), extract(century FROM i), extract(decade FROM i),
       extract(year FROM i), extract(quarter FROM i), extract(month FROM i), extract(day FROM i), extract(hour FROM i),
       extract(minute FROM i), extract(second FROM i), extract(milliseconds FROM i), extract(microseconds FROM i),
       date_part('epoch', i), date_part('second', i), date_trunc('hour', i), date_trunc('year', i)
FROM ivals WHERE id <= 31 ORDER BY id;

SELECT id, i FROM ivals ORDER BY i, id;

SELECT '1 day'::interval = '24 hours', '1 mon'::interval = '30 days', '1 year'::interval = '360 days',
       '1 day'::interval < '23:59:59.999999', interval '1' year, interval '1-2' year to month,
       interval '3 4:05:06.789' day to second(1), interval '4:05:06.789' minute to second, interval '12345' second,
       interval '1.5' hour, '1 day 02:03:04.56789'::interval(2), make_interval(1, 2, 3, 4, 5, 6, 7.5),
       make_interval(secs => -1.5), make_interval(days => 10);

SELECT v, (pg_input_error_info(v, 'interval')).*
FROM (VALUES ('1 fortnight'), ('P1H'), ('1 day 2 day'), ('9999999999 years'), ('PT'), ('1 year 13 months x'), ('@'),
             ('2147483648 days'), ('P1.5Y2.5M'), ('1:2:3:4')) t(v) ORDER BY v;

-- Arithmetic with dates and timestamps across month ends and leap years.
SELECT d, d + interval '1 month', d + interval '1 month' + interval '1 month', d + interval '2 months', d - interval '1 month',
       d + interval '1 year', d + interval '1 day', d + 30, (d + interval '1 month')::date - d,
       age(d + interval '1 month', d), date_trunc('month', d) + interval '1 month - 1 day'
FROM (VALUES (date '2024-01-31'), ('2023-01-31'), ('2024-02-29'), ('2100-02-28'), ('2000-02-29'), ('2024-03-31'),
             ('1900-02-28'), ('0001-01-01'), ('0001-12-31 BC')) t(d)
ORDER BY d;

SELECT t, t + interval '1 month 1 day 1 hour', t - interval '13 months', t + interval '24 hours' = t + interval '1 day',
       age(timestamp '2024-03-31 12:00', t), t - timestamp '2000-01-01', justify_hours(t - timestamp '2000-01-01')
FROM (VALUES (timestamp '2024-01-31 23:30'), ('2024-02-29 00:00:00.5'), ('1999-12-31 23:59:59.999999'),
             ('2023-02-28 12:00'), ('1582-10-04 00:00'), ('0044-03-15 12:00 BC')) v(t)
ORDER BY t;

SELECT timestamptz '2024-03-10 01:30 America/New_York' + interval '1 day',
       timestamptz '2024-03-10 01:30 America/New_York' + interval '24 hours',
       (timestamptz '2024-11-03 00:30 America/New_York' + interval '1 day') AT TIME ZONE 'America/New_York',
       timestamptz '2024-01-01 00:00+00' AT TIME ZONE 'Asia/Kathmandu', timestamp '2024-06-01 12:00' AT TIME ZONE 'Europe/Berlin',
       timezone('UTC-3', timestamp '2024-06-01 12:00'), '2024-06-01 12:00:00+05:45'::timestamptz;

SELECT d, extract(dow FROM d), extract(isodow FROM d), extract(doy FROM d), extract(week FROM d), extract(isoyear FROM d),
       extract(quarter FROM d), extract(julian FROM d), extract(epoch FROM d), extract(century FROM d), extract(millennium FROM d),
       extract(decade FROM d), to_char(d, 'IYYY-IW-ID'), date_part('day', d)
FROM (VALUES (date '2024-12-30'), ('2021-01-03'), ('2000-01-01'), ('2001-01-01'), ('0001-01-01'), ('0001-12-31 BC'),
             ('1970-01-01'), ('294276-12-31')) t(d)
ORDER BY d;

SELECT ts, extract(hour FROM ts), extract(minute FROM ts), extract(second FROM ts), extract(milliseconds FROM ts),
       extract(microseconds FROM ts), extract(epoch FROM ts), extract(timezone FROM ts::timestamptz), date_part('dow', ts)
FROM (VALUES (timestamp '2024-02-29 13:14:15.123456'), ('infinity'), ('-infinity'), ('1970-01-01 00:00:00.000001')) t(ts)
ORDER BY ts;

-- Infinities, and special values that do not depend on the clock.
SELECT 'infinity'::interval + '1 day', '-infinity'::interval - '1 year', 'infinity'::interval * -1, isfinite('infinity'::interval),
       'infinity'::timestamp - '2024-01-01'::timestamp, '2024-01-01'::date + 'infinity'::interval,
       'infinity'::interval > '178000000 years', -'infinity'::interval, extract(epoch FROM 'infinity'::interval),
       extract(day FROM '-infinity'::interval), justify_days('infinity'::interval), 'infinity'::interval / 2;

SELECT 'epoch'::date, 'epoch'::timestamp, 'epoch'::timestamptz, 'infinity'::date, '-infinity'::timestamp,
       'infinity'::timestamptz > now(), isfinite('infinity'::date), isfinite('epoch'::date), 'allballs'::time,
       'J2451545'::date, ('today'::date - 'yesterday'::date), 'tomorrow'::date > 'today'::date, 'now'::timestamptz IS NOT NULL,
       'today'::timestamp = date_trunc('day', 'now'::timestamp);

--@ error 22008
SELECT 'infinity'::timestamp - 'infinity'::timestamp;

--@ error 22008
SELECT 'infinity'::interval + '-infinity'::interval;

--@ error 22008
SELECT '2147483647 months'::interval + '1 month';

--@ error 0A000
SELECT extract(timezone FROM interval '1 hour');

--@ error 22008
SELECT date '5874897-12-31' + 1;

-- time and timetz: precision, rounding, 24:00:00 and the 60th second.
SELECT t AS src, t::time(0), t::time(2), t::time(5) FROM (VALUES (time '12:34:56.789012'), ('23:59:59.9999995'), ('23:59:59.5'),
       ('00:00:00.0000005'), ('24:00:00'), ('23:59:60'), ('12:00:60.5')) v(t) ORDER BY 1;

SELECT '12:34:56.5'::time(0), '23:59:59.6'::time(0), '23:59:59.999999'::time, '24:00'::time = '00:00'::time,
       '24:00'::time > '23:59:59.999999', time '23:30' + interval '1 hour', time '01:00' - interval '2 hours',
       time '10:00' - time '12:30', time '24:00' - time '00:00', extract(epoch FROM time '24:00'),
       '04:05:06 PM'::time, '040506'::time, '4:05'::time(1);

SELECT t AS src, t::time, extract(timezone FROM t), extract(timezone_hour FROM t), extract(timezone_minute FROM t),
       t + interval '13 hours', t AT TIME ZONE 'UTC', t::time(0), t::timetz(1)
FROM (VALUES (timetz '12:00+05:30'), ('12:00-08'), ('23:59:59.999+14'), ('00:00:00-15:59'), ('24:00:00+00'),
             ('12:00:00.123456 UTC'), ('03:00 GMT+2')) v(t)
ORDER BY 1;

SELECT timetz '12:00+00' = timetz '13:00+01', timetz '12:00+00' < timetz '13:00+01', timetz '12:00+00' > timetz '12:00+01',
       timetz '12:00+05' - interval '1 hour', time '12:00' AT TIME ZONE 'Asia/Tokyo' IS NOT NULL;

SELECT v, t, (pg_input_error_info(v, t)).*
FROM (VALUES ('24:00:01', 'time'), ('23:60:00', 'time'), ('12:00:61', 'time'), ('12:00 bogus', 'time'),
             ('12:00+16', 'timetz'), ('25:00+00', 'timetz'), ('12:00 Mars/Olympus', 'timetz'), ('12::00', 'time')) t(v, t)
ORDER BY t, v;

--@ error 22008
SELECT '24:00:01'::time;

-- A precision above the maximum is reduced, with a warning.
SELECT '12:00:00.1234567'::time(7);

-- numeric in depth: result scales of every operator and function.
SELECT a, b, a + b, a - b, a * b, a / b, scale(a + b), scale(a * b), scale(a / b), a % b, div(a, b), mod(a, b),
       round(a / b, 3), trunc(a / b, 1)
FROM (VALUES (1.10, 2.200), (10, 4), (1, 3), (2, 3.000), (-7.5, 2), (7.5, -2), (123456789.123456789, 0.001),
             (1e-20, 3), (0.000, 7), (1e20, 7e-5), (-0.0001, 0.0003)) t(a, b)
ORDER BY a, b;

SELECT x, sqrt(x), scale(sqrt(x)), ln(x), scale(ln(x)), log(x), log10(x), exp(ln(x)), power(x, 0.5), power(x, 3),
       scale(power(x, 3)), power(x, -2), trim_scale(x), min_scale(x), scale(x)
FROM (VALUES (2::numeric), (0.5), (100.000), (1e-10), (123456789012345678901234567890), (1.0000000000000000001), (9.99)) t(x)
ORDER BY x;

SELECT exp(1::numeric), exp(1.0000000000), ln(2::numeric), log(2, 8), log(10::numeric, 1000.0), power(2::numeric, 100),
       power(10::numeric, -10), power(0.5::numeric, 0.5), power(-8::numeric, 3), power(2.5, 2), 2.0 ^ 0.5, (-2.0) ^ 3,
       power(1.000001::numeric, 1e6), length(trunc(power(10::numeric, 131071))::text), 9.99 ^ 9.99;

SELECT x, round(x), round(x, 1), round(x, -1), trunc(x), ceil(x), floor(x), round(x::float8), sign(x), abs(x)
FROM (VALUES (2.5), (-2.5), (0.5), (1.5), (2.45), (-2.45), (25), (-15), (0.0), (-0.0)) t(x) ORDER BY 1, 3;

SELECT x, width_bucket(x, 0, 10, 5), width_bucket(x, 10, 0, 5), width_bucket(x::float8, 0, 10, 5),
       width_bucket(x, ARRAY[0, 2.5, 5, 7.5]::numeric[])
FROM (VALUES (-1.0), (0), (2.5), (9.999), (10), (11), (5)) t(x) ORDER BY 1;

SELECT gcd(12::numeric, 18), lcm(12::numeric, 18), gcd(0::numeric, 0), gcd(-12, 18), lcm(-4, 6), gcd(1.5, 2.25),
       gcd(9223372036854775807, 3), lcm(1000000000000::numeric, 999999999999), gcd(1e30, 1e20), lcm(0, 5),
       factorial(0), factorial(20), factorial(25), factorial(100)::text ~ '^9332621544', gcd(-2147483648, 6);

SELECT 12345::numeric(5,-2), 12355::numeric(5,-2), 12355::numeric(3,-2), 0.00123::numeric(3,5), 0.0012345::numeric(3,5),
       1.5::numeric(2,1), 99.95::numeric(4,2), '1e2'::numeric(5,-3), -0.004::numeric(3,2), numeric '1.23e-5', 1e-5::numeric(10,10);

SELECT x FROM (VALUES ('NaN'::numeric), ('Infinity'), ('-Infinity'), (0), (-1e100), (1e100), ('-0.0'), (NULL)) t(x)
ORDER BY x NULLS FIRST;

SELECT 'NaN'::numeric = 'NaN', 'NaN'::numeric > 'Infinity', 'Infinity'::numeric + 1, 'Infinity'::numeric - 'Infinity',
       'Infinity'::numeric * 0, '-Infinity'::numeric * -2, 1 / 'Infinity'::numeric, 'Infinity'::numeric / 'Infinity',
       sqrt('Infinity'::numeric), 'NaN'::numeric + 1, round('Infinity'::numeric), 'Infinity'::numeric::float8,
       '-Infinity'::float8::numeric, 'NaN'::float4::numeric, max(x), min(x), sum(x), avg(x)
FROM (VALUES (1::numeric), ('Infinity'), (-5)) t(x);

SELECT x, x::float8, x::float8::numeric, x::float4, x::float4::numeric, x::float8::numeric = x
FROM (VALUES (0.1), (1.0000000000000002), (123456789012345678901234567890.123), (1e-30), (3.4028235e38), (1e30)) t(x) ORDER BY 1;

SELECT sum(x), avg(x), stddev_samp(x), var_pop(x), min(x), max(x), scale(sum(x)), scale(avg(x))
FROM (SELECT (g * 1.05)::numeric(10,2) AS x FROM generate_series(1, 300) g) s;

SELECT v, t, (pg_input_error_info(v, t)).*
FROM (VALUES ('1.2.3', 'numeric'), ('1e131072', 'numeric'), ('1000', 'numeric(5,2)'), ('999.995', 'numeric(5,2)'),
             ('123550', 'numeric(3,-2)'), ('NaNa', 'numeric'), ('- 1', 'numeric'), ('0x1G', 'numeric'), ('Infinity', 'numeric(3,1)'),
             ('1_000_', 'numeric')) t(v, t)
ORDER BY t, v;

--@ error 22012
SELECT 1::numeric / 0;

--@ error 2201E
SELECT ln(0::numeric);

--@ error 2201F
SELECT power(-8::numeric, 1.0 / 3);

--@ error 22003
SELECT factorial(-1);

--@ error 22003
SELECT 999.995::numeric(5,2);

--@ error 22023
SELECT 1::numeric(1001, 0);

-- float in depth.
SELECT x, x::text::float8 = x, -x, abs(x), sign(x), x::numeric, x + 1, x::text
FROM (VALUES (0.1::float8), (0.1 + 0.2), (1e-320), (2.2250738585072014e-308), (1.7976931348623157e308), (-0.0::float8),
             (1/3::float8), (123456789012345680000), (5e-324), (16777217)) t(x)
ORDER BY 1;

SELECT 'NaN'::float8, 'Infinity'::float8, '-inf'::float8, ' +INFINITY '::float8, 'nan'::float4, '-0'::float8,
       'NaN'::float8 = 'NaN', 'NaN'::float8 > 'Infinity', 'Infinity'::float8 - 'Infinity', 0 * 'Infinity'::float8,
       '-0'::float8 = '0', 1 / '-Infinity'::float8, 'Infinity'::float8::float4,
       '3.4e38'::float4, '1.4e-45'::float4, 0.1::float4 = 0.1::float8, 0.1::float4::float8, 0.5::float4 = 0.5::float8;

SELECT x FROM (VALUES ('NaN'::float8), ('Infinity'), ('-Infinity'), (0), ('-0'), (1e308), (-1e308), (NULL), (5e-324)) t(x)
ORDER BY x NULLS LAST;

SELECT x, sind(x), cosd(x), tand(x), cotd(x) FROM (VALUES (0::float8), (30), (45), (60), (90), (135), (180), (270), (360), (-30)) t(x)
ORDER BY 1;

SELECT asind(0.5), acosd(0.5), atand(1), atan2d(1, -1), asind(-1), acosd(-1), atand('Infinity'), atan2d(0, -0.0::float8),
       sin(pi()), cos(pi()), tan(pi() / 4), cot(1), asin(1), acos(0), atan(1), atan2(1, 1), degrees(pi()), radians(180),
       pi(), atanh(1::float8), atanh(-1::float8);

SELECT x, sinh(x), cosh(x), tanh(x), asinh(x), acosh(abs(x) + 1), atanh(x / 2), erf(x), erfc(x), cbrt(x), exp(x), ln(abs(x) + 1)
FROM (VALUES (0::float8), (0.5), (1), (-1), (1.5), (-0.25)) t(x) ORDER BY 1;

SELECT x, gamma(x), lgamma(x) FROM (VALUES (1::float8), (0.5), (5), (10.5), (-1.5), (171), (1e-300), (-0.5)) t(x) ORDER BY 1;

SELECT cbrt(27), cbrt(-8), sqrt(2::float8), power(2::float8, 0.5), power(-8::float8, 3), exp(709.78::float8),
       ln(1e-300::float8), log(1e-300::float8), round(2.5::float8), round(3.5::float8), round(-2.5::float8),
       trunc(-2.7::float8), ceil(-0.5::float8), floor(-0.5::float8), float4 '1.1' + float4 '2.2', float4 '0.1' * 3,
       float8 '0.1' * 3, float4 '16777216' + 1, 9007199254740993::float8, 9007199254740993::float8::bigint,
       1e15::float4::bigint, float4 '3.14159265358979';

SELECT v, t, (pg_input_error_info(v, t)).*
FROM (VALUES ('1e309', 'float8'), ('1e39', 'float4'), ('1e-400', 'float8'), ('1e-50', 'float4'), ('1.2.3', 'float8'),
             ('infinit', 'float4'), ('', 'float8'), ('0x10', 'float8')) t(v, t)
ORDER BY t, v;

--@ error 22012
SELECT 1 / 0::float8;

--@ error 22003
SELECT 1e300::float8 * 1e300;

--@ error 22003
SELECT 1e-300::float8 * 1e-300;

--@ error 22003
SELECT acos(2::float8);

--@ error 2201F
SELECT power(-1::float8, 0.5);

-- Integer arithmetic at the edges of every width, then each overflow.
SELECT int2 '32767' + int2 '0', int2 '-32768' + int2 '32767', int2 '-32767' - int2 '1', int2 '181' * int2 '181',
       int2 '-32768' / int2 '1', int2 '-32768' % int2 '-1', int2 '-32768' / int2 '2', -int2 '-32767', abs(int2 '-32767'),
       int2 '-32768' & int2 '255', int2 '-32768' | int2 '1', int2 '32767' # int2 '-1', ~int2 '0', int2 '1' << 14,
       int2 '-32768' >> 15, int2 '16384' << 1, int2 '-7' / int2 '2', int2 '-7' % int2 '2';

SELECT 2147483647 + 0, -2147483648 + 2147483647, -2147483647 - 1, 46340 * 46340, -2147483648 / 1, -2147483648 % -1,
       -2147483648 / 2, -(-2147483647), abs(-2147483647), -2147483648 & 65535, 1 << 30, 1 << 31, -2147483648 >> 31,
       ~0, 2147483647 # -1, 7 / -2, -7 % 3, 7 % -3, div(-7, 2), mod(-7, 2);

SELECT int8 '9223372036854775807' + 0, int8 '-9223372036854775808' + int8 '9223372036854775807', int8 '-9223372036854775807' - 1,
       int8 '3037000499' * int8 '3037000499', int8 '-9223372036854775808' / 1, int8 '-9223372036854775808' % -1,
       -int8 '-9223372036854775807', abs(int8 '-9223372036854775807'), int8 '1' << 62, int8 '1' << 63,
       int8 '-9223372036854775808' >> 63, ~int8 '0', int8 '-9223372036854775808' # int8 '-1', int2 '32767' + int8 '1',
       2147483647::int8 + 1, int2 '-32768' * 4, 32767::int2 * 65536::int4;

SELECT '1_000'::int4, '0x7FFF'::int2, '0o777'::int4, '0b101'::int8, '-0x8000000000000000'::int8, ' +42 '::int4, 1_000_000,
       (pg_input_error_info('32768', 'int2')).message, (pg_input_error_info('-9223372036854775809', 'int8')).message,
       (pg_input_error_info('1__0', 'int4')).message, (pg_input_error_info('0x', 'int4')).message,
       (pg_input_error_info('12abc', 'int8')).message, (pg_input_error_info('', 'int2')).message;

--@ error 22003
SELECT int2 '32767' + int2 '1';

--@ error 22003
SELECT int8 '-9223372036854775808' / -1;

--@ error 22003
SELECT 40000::int4::int2;

--@ error 22012
SELECT 1::int2 / 0::int2;

-- uuid versions from literal values.
SELECT u, uuid_extract_version(u), uuid_extract_timestamp(u), u < 'ffffffff-ffff-ffff-ffff-ffffffffffff'::uuid
FROM (VALUES ('a0eebc99-9c0b-11ef-bb6d-6bb9bd380a11'::uuid), ('017f22e2-79b0-7cc3-98c4-dc0c0c07398f'),
             ('f81d4fae-7dec-41d0-a765-00a0c91e6bf6'), ('00000000-0000-0000-0000-000000000000'),
             ('5df41881-3aed-3515-88a7-2f4a814cf09e'), ('C232AB00-9414-11EC-B3C8-9F6BDECED846'),
             ('0193a3c4-4e5f-7000-8000-000000000000'), ('{a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11}'),
             ('a0eebc999c0b4ef8bb6d6bb9bd380a11'), ('ffffffff-ffff-ffff-ffff-ffffffffffff')) t(u)
ORDER BY u;

--@ error 22P02
SELECT 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11-'::uuid;

-- Enums: sort order after values are added in the middle, renames, and errors.
CREATE TYPE size AS ENUM ('small', 'large');
ALTER TYPE size ADD VALUE 'medium' BEFORE 'large';
ALTER TYPE size ADD VALUE 'tiny' BEFORE 'small';
ALTER TYPE size ADD VALUE 'huge';
ALTER TYPE size ADD VALUE 'mid-large' AFTER 'medium';
ALTER TYPE size ADD VALUE IF NOT EXISTS 'medium';
ALTER TYPE size RENAME VALUE 'huge' TO 'enormous';
SELECT enumlabel, enumsortorder FROM pg_enum WHERE enumtypid = 'size'::regtype ORDER BY enumsortorder;
SELECT enum_range(NULL::size), enum_first(NULL::size), enum_last(NULL::size), enum_range('medium'::size, 'enormous'),
       enum_range(NULL, 'medium'::size), enum_range('large'::size, NULL), enum_range('large'::size, 'small'),
       'tiny'::size < 'small', 'mid-large'::size BETWEEN 'medium' AND 'large', 'small'::size::text, 'large'::text::size,
       (pg_input_error_info('gigantic', 'size')).message;

CREATE TABLE sized (id int PRIMARY KEY, s size);
INSERT INTO sized SELECT g, (enum_range(NULL::size))[1 + g * 7 % 6] FROM generate_series(1, 60) g;
SELECT s, count(*), min(id), max(id) FROM sized GROUP BY s ORDER BY s;
CREATE INDEX sized_s ON sized (s);
SET enable_seqscan = off;
SELECT id, s FROM sized WHERE s > 'mid-large' ORDER BY s, id LIMIT 8;
RESET enable_seqscan;

--@ error 42710
ALTER TYPE size ADD VALUE 'small';

-- Arrays in depth.
SELECT a, array_lower(a, 1), array_upper(a, 1), array_dims(a), array_ndims(a), cardinality(a), array_length(a, 1)
FROM (VALUES ('[2:4]={1,2,3}'::int[]), ('{{1,2},{3,4},{5,6}}'), ('[-1:0][3:4]={{1,2},{3,4}}'), ('{}'),
             ('{{{1},{2}},{{3},{4}}}'), ('[0:0]={7}')) t(a)
ORDER BY array_dims(a) NULLS FIRST;

SELECT a[1:2], a[2:], a[:1], a[2][1], a[1:2][2], a[0], a[5], a[2:2][1:1], a[:][1:1], b, b[2], b[3:4], b[:2], b[4:]
FROM (VALUES ('{{1,2},{3,4},{5,6}}'::int[], '[2:4]={10,20,30}'::int[])) t(a, b);

CREATE TABLE arr (id int PRIMARY KEY, a int[], t text[], m int[][]);
INSERT INTO arr VALUES (1, '{1,2,3}', '{a,"b c","",NULL,"NULL","quote\"d"}', '{{1,2},{3,4}}'),
                       (2, '[0:2]={0,1,2}', '{}', '{}'), (3, NULL, '{x}', '{{NULL,2},{3,NULL}}');
UPDATE arr SET a[5] = 5 WHERE id = 1;
UPDATE arr SET a[-2] = -2 WHERE id = 2;
UPDATE arr SET a[1:2] = '{9,9}' WHERE id = 3;
UPDATE arr SET m[2][1] = 30 WHERE id = 1;
SELECT id, a, array_dims(a), t, m FROM arr ORDER BY id;

--@ binary
SELECT id, a, t, m FROM arr ORDER BY id;

--@ error 2202E
UPDATE arr SET m[3][3] = 1 WHERE id = 1;

SELECT array_position('{a,b,c,b}'::text[], 'b'), array_position('{a,b,c,b}'::text[], 'b', 3), array_positions('{a,b,c,b}'::text[], 'b'),
       array_position('{1,NULL,3}'::int[], NULL), array_positions('{1,NULL,3,NULL}'::int[], NULL), array_position('[5:7]={a,b,c}'::text[], 'c'),
       array_replace('{1,2,1,NULL}'::int[], 1, 9), array_replace('{1,NULL}'::int[], NULL, 0), array_remove('{1,2,1,NULL}'::int[], 1),
       array_remove('{1,NULL}'::int[], NULL), array_cat('{1,2}'::int[], '{{3,4}}'), array_cat('{{1,2}}'::int[], '{{3,4}}'),
       array_append('[3:3]={1}'::int[], 2), array_prepend(0, '[3:3]={1}'::int[]), array_fill(7, '{2,3}', '{0,5}'),
       trim_array('{1,2,3,4}'::int[], 2), array_reverse('{1,2,3}'::int[]), array_reverse('{{1,2},{3,4}}'::int[]),
       array_sort('{3,1,NULL,2}'::int[]), array_sort('{3,1,NULL,2}'::int[], true, false), array_sort('{b,A,a,B}'::text[]),
       array_to_string('{1,NULL,3}'::int[], '-', '*'), string_to_array('a,b,,c', ',', ''), array_ndims(array_fill(1, '{1,1,1}'));

SELECT * FROM unnest('{{1,2},{3,4}}'::int[], '{a,b,c}'::text[]) WITH ORDINALITY u(n, t, o);
SELECT generate_subscripts('[3:5]={a,b,c}'::text[], 1), generate_subscripts('{{1,2},{3,4},{5,6}}'::int[], 2, true);

SELECT x, x = ANY ('{1,2,NULL}'::int[]), x = ALL ('{1,1}'::int[]), x <> ALL ('{2,NULL}'::int[]), x = SOME ('{}'::int[]),
       x = ALL ('{}'::int[]), x IN (1, NULL), x NOT IN (2, NULL), x < ANY ('{0,5}'::int[]), x > ALL ('{NULL}'::int[])
FROM (VALUES (1), (2), (3), (NULL)) t(x) ORDER BY x NULLS LAST;

SELECT a, b, a = b, a < b, a > b, a @> b, a <@ b, a && b
FROM (VALUES ('{1,2}'::int[], '{1,2,3}'::int[]), ('{1,3}', '{1,2,3}'), ('{{1,2}}', '{1,2}'), ('[0:1]={1,2}', '{1,2}'),
             ('{}', '{NULL}'), ('{NULL}', '{NULL}'), ('{2}', '{1,99}')) t(a, b)
ORDER BY a, b;

CREATE TYPE point3 AS (x int, y int, z int);
CREATE TYPE track AS (name text, pts point3[], tags text[]);
SELECT ROW('t1', ARRAY[ROW(1,2,3)::point3, ROW(4,5,NULL)::point3], '{a,b}')::track,
       (ROW('t1', ARRAY[ROW(1,2,3)::point3], '{a}')::track).pts[1].z,
       ARRAY[ROW('a', '{}', '{x,"y z"}')::track, ROW(NULL, NULL, NULL)::track],
       '{"(t2,\"{\"\"(1,2,3)\"\",\"\"(4,5,6)\"\"}\",\"{p,q}\")"}'::track[];

SELECT v, t, (pg_input_error_info(v, t)).*
FROM (VALUES ('{1,2', 'int[]'), ('{{1},{2,3}}', 'int[]'), ('[1:2]={1}', 'int[]'), ('{1,"a}', 'text[]'), ('[2:1]={}', 'int[]'),
             ('{1,{2}}', 'int[]'), ('{1,2}x', 'int[]'), ('[1:2', 'int[]'), ('{a,b}', 'int[]'), ('{"(1,2)"}', 'point3[]')) t(v, t)
ORDER BY t, v;

--@ error 0A000
SELECT array_remove('{{1,2},{3,4}}'::int[], 1);

--@ error 54000
SELECT array_fill(1, '{100000,100000}');

-- Composite types: comparisons with NULLs, IS DISTINCT FROM, row-wise IN, expansion, nested assignment.
SELECT ROW(1, NULL) = ROW(1, 2), ROW(1, NULL) <> ROW(2, 2), ROW(1, NULL) < ROW(2, NULL), ROW(1, NULL) < ROW(1, 2),
       ROW(1, 2) IS NULL, ROW(NULL, NULL) IS NULL, ROW(NULL, NULL) IS NOT NULL, ROW(1, NULL) IS NOT NULL,
       ROW(1, NULL) IS DISTINCT FROM ROW(1, NULL), ROW(1, NULL) IS NOT DISTINCT FROM ROW(1, 2), (1, 2) IN ((1, 2), (3, 4)),
       (1, NULL) IN ((1, 2), (3, 4)), (1, NULL) NOT IN ((2, 2)), (1, 2) = ANY (ARRAY[ROW(1, 2), ROW(3, 4)]),
       ROW(1, 2, 3) > ROW(1, 1, NULL), ROW(1, 2) <= ROW(1, 2), ROW(NULL, NULL, NULL)::point3 IS NULL;

CREATE TABLE trips (id int PRIMARY KEY, start point3, route track, legs point3[]);
INSERT INTO trips VALUES (1, ROW(0, 0, 0), ROW('r1', ARRAY[ROW(1,1,1)::point3], '{x}'), ARRAY[ROW(1,2,3)::point3]),
                         (2, NULL, NULL, NULL), (3, ROW(NULL, NULL, NULL), ROW(NULL, '{}', NULL), '{}');
UPDATE trips SET start.y = 5, route.name = 'renamed', legs[2].x = 7 WHERE id = 1;
UPDATE trips SET start.x = 1, route.tags[2] = 'second' WHERE id IN (2, 3);
INSERT INTO trips (id, start.x, start.z, route.name) VALUES (4, 10, 30, 'partial');
SELECT id, start, route, legs, (start).*, (route).name, start IS NULL, start IS NOT NULL FROM trips ORDER BY id;
SELECT t.* FROM trips t ORDER BY id;
SELECT (t.start).*, (r).* FROM trips t, LATERAL (SELECT t.route AS r) s ORDER BY t.id;
SELECT start, count(*) FROM trips GROUP BY start ORDER BY start NULLS FIRST;
SELECT a.id, b.id, a.start = b.start, a.start < b.start, a.start IS DISTINCT FROM b.start, a.start *= b.start
FROM trips a, trips b WHERE a.id <= b.id ORDER BY a.id, b.id;

--@ binary
SELECT id, start, route, legs FROM trips ORDER BY id;

SELECT v, (pg_input_error_info(v, 'point3')).*
FROM (VALUES ('(1,2)'), ('(1,2,3,4)'), ('(1,2,x)'), ('1,2,3'), ('(1,2,3)x'), ('(1,"2,3)')) t(v) ORDER BY v;

--@ error 42601
SELECT ROW(1, 2) < ROW(1, 2, 3);

-- Ranges and multiranges beyond what values_in_tables.sql does.
CREATE FUNCTION float8_diff(float8, float8) RETURNS float8 LANGUAGE sql IMMUTABLE STRICT RETURN $1 - $2;
CREATE TYPE floatrange AS RANGE (subtype = float8, subtype_diff = float8_diff);

SELECT r, lower(r), upper(r), lower_inc(r), upper_inc(r), lower_inf(r), upper_inf(r), isempty(r), r::text AS txt
FROM (VALUES ('[1,5)'::int4range), ('(1,5]'), ('[1,1]'), ('(1,1)'), ('[1,2)'), ('(,5)'), ('[3,)'), ('empty'), ('(,)'),
             (int4range(1, 5, '()')), (int4range(NULL, NULL, '[]'))) t(r)
ORDER BY r;

SELECT daterange('2024-01-31', '2024-03-01', '(]'), daterange('-infinity', 'infinity', '[]'),
       daterange('2024-02-28', '2024-02-29', '()'), '[2024-01-01,infinity]'::daterange, tsrange('2024-01-01', '2024-01-01', '[]'),
       tstzrange('2024-01-01 00:00+05', '2024-01-01 00:00+00'), numrange(1.5, NULL), floatrange(1.5, 'Infinity'),
       floatrange('-Infinity', 2, '[]'), int8range(9223372036854775806, NULL, '[]'), upper(daterange('2024-01-01', 'infinity', '[]')),
       upper_inf(daterange('2024-01-01', 'infinity', '[]'));

SELECT a, b, a + b, a * b, a - b, a @> b, a <@ b, a && b, a << b, a >> b, a &< b, a &> b, a -|- b, a = b, a < b,
       range_merge(a, b)
FROM (VALUES ('[1,5)'::int4range, '[3,8)'::int4range), ('[1,5)', '[5,8)'), ('[1,5)', 'empty'), ('(,5)', '[3,8)'),
             ('[3,4)', '[1,10)'), ('empty', 'empty'), ('[1,5)', '(,)'), ('[5,6]', '(6,8)'), ('(4,6)', '[5,5]')) t(a, b)
ORDER BY a, b;

SELECT a, b, a + b, a * b, a - b, a @> b, a <@ b, a && b, a << b, a >> b, a &< b, a &> b, a -|- b, a = b, a < b
FROM (VALUES ('{[1,3),[5,8)}'::int4multirange, '{[2,6)}'::int4multirange), ('{[1,3)}', '{[3,4)}'), ('{}', '{[1,2)}'),
             ('{(,3),[10,)}', '{[0,20)}'), ('{[1,2),[3,4),[5,6)}', '{[3,4)}')) t(a, b)
ORDER BY a, b;

SELECT m, lower(m), upper(m), isempty(m), lower_inf(m), upper_inc(m), range_merge(m), multirange(range_merge(m)), m @> 7,
       m @> '[2,3)'::int4range, '[0,100)'::int4range @> m, m && '[4,6)'::int4range, m << '[100,200)'::int4range,
       m -|- '[8,9)'::int4range, (SELECT array_agg(u) FROM unnest(m) u)
FROM (VALUES ('{[1,3), [5,8)}'::int4multirange), ('{}'), ('{(,0), [7,7], [9,)}')) t(m)
ORDER BY m;

SELECT r, r - '[0,2)'::int4range, int4multirange(r) - '{[3,4)}'::int4multirange, int4multirange(r, '[20,30)'),
       range_agg(r) OVER (ORDER BY r ROWS BETWEEN 1 PRECEDING AND CURRENT ROW)
FROM (VALUES ('[1,5)'::int4range), ('[4,10)'), ('[12,15)'), ('empty')) t(r) ORDER BY r;

SELECT datemultirange(daterange('2024-01-01', '2024-02-01'), daterange('2024-01-15', '2024-03-01'), daterange('2024-06-01', NULL)),
       nummultirange(numrange(1.5, 2.5), numrange(2.5, 3)), '{[1.5,2.5], (3,4)}'::nummultirange * '{[2,3.5)}',
       floatrange(1, 4) * floatrange(2, 3), int4range(1, 10) - int4range(1, 5), range_intersect_agg(r), range_agg(r)
FROM (VALUES ('[1,10)'::int4range), ('[5,15)')) t(r);

SELECT v, t, (pg_input_error_info(v, t)).*
FROM (VALUES ('[1,2]x', 'int4range'), ('(1,2,3)', 'int4range'), ('[5,1)', 'int4range'), ('[1,2', 'int4range'),
             ('{[1,2) [3,4)}', 'int4multirange'), ('{[1,2), empty, [3', 'int4multirange'), ('[2147483647,2147483647]', 'int4range'),
             ('[a,b)', 'int4range'), ('{[2024-01-01,2023-01-01)}', 'datemultirange'), ('emptyish', 'numrange')) t(v, t)
ORDER BY t, v;

--@ error 22000
SELECT int4range(5, 1);

--@ error 22000
SELECT '[1,5)'::int4range + '[6,8)';

--@ error 22003
SELECT int8range(9223372036854775807, 9223372036854775807, '[]');

-- A reservation table with an exclusion constraint on ranges, its index
-- answers compared with sequential scans.
CREATE TABLE bookings (id int PRIMARY KEY, room int, during tsrange, spans int4multirange,
                       EXCLUDE USING gist (during WITH &&) WHERE (room = 1));
INSERT INTO bookings
SELECT g, 1 + g % 5, tsrange(timestamp '2024-01-01' + g * interval '7 hours', timestamp '2024-01-01' + g * interval '7 hours' + (1 + g % 6) * interval '1 hour'),
       int4multirange(int4range(g % 50, g % 50 + 3), int4range(g % 50 + 10, g % 50 + 10 + g % 4))
FROM generate_series(1, 400) g;

--@ error 23P01
INSERT INTO bookings VALUES (1000, 1, '[2024-01-02 11:30, 2024-01-02 12:30)', '{}');

CREATE INDEX bookings_spans_gist ON bookings USING gist (spans);
CREATE INDEX bookings_during_spgist ON bookings USING spgist (during);
ANALYZE bookings;

CREATE VIEW range_questions AS
SELECT 'during &&' AS q, id FROM bookings WHERE during && tsrange('2024-01-10', '2024-01-11')
UNION ALL SELECT 'during @>', id FROM bookings WHERE during @> timestamp '2024-02-01 03:00'
UNION ALL SELECT 'during <<', id FROM bookings WHERE during << tsrange('2024-01-02', '2024-01-03')
UNION ALL SELECT 'during -|-', id FROM bookings WHERE during -|- tsrange('2024-01-03 04:00', '2024-01-03 05:00')
UNION ALL SELECT 'spans @>', id FROM bookings WHERE spans @> 42
UNION ALL SELECT 'spans &&', id FROM bookings WHERE spans && int4range(5, 7)
UNION ALL SELECT 'spans <@', id FROM bookings WHERE spans <@ int4range(0, 20);

CREATE TABLE range_answers_seq AS SELECT * FROM range_questions ORDER BY 1, 2;
SELECT q, count(*), sum(id) FROM range_answers_seq GROUP BY q ORDER BY q;

SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM bookings WHERE during && tsrange('2024-01-10', '2024-01-11');
EXPLAIN (COSTS OFF) SELECT id FROM bookings WHERE spans @> 42;
CREATE TABLE range_answers_idx AS SELECT * FROM range_questions ORDER BY 1, 2;
RESET enable_seqscan;
(SELECT * FROM range_answers_seq EXCEPT SELECT * FROM range_answers_idx)
UNION ALL (SELECT * FROM range_answers_idx EXCEPT SELECT * FROM range_answers_seq);

-- One table of many of these types: binary, parameters, COPY round trips.
CREATE TABLE misc (
    id   int PRIMARY KEY,
    rc   regclass,
    rt   regtype,
    lsn  pg_lsn,
    x8   xid8,
    t    tid,
    ch   "char",
    nm   name,
    bv   varbit,
    m    money,
    iv   interval,
    tm   time(3),
    tz   timetz,
    n    numeric,
    f4   float4,
    f8   float8,
    i2   int2,
    i8   int8,
    u    uuid,
    sz   size,
    arr  int[],
    pt   point3,
    rg   int8range,
    mr   datemultirange
);

INSERT INTO misc
SELECT g,
       (ARRAY['pg_class', 'refs', 'bits', 'misc', 'plainer."Renamed Items"'])[1 + g % 5]::regclass,
       (ARRAY['int4', 'text', 'numeric(10,2)', 'size', 'point3[]', 'timestamptz'])[1 + g % 6]::regtype,
       (to_hex(g * 7) || '/' || to_hex(g * 104729))::pg_lsn,
       (g::bigint * 4294967311)::text::xid8,
       ('(' || g / 7 || ',' || g % 7 + 1 || ')')::tid,
       chr(33 + g % 90)::"char",
       ('name_' || g || repeat('x', g % 60))::name,
       (g * 7919)::bit(20)::varbit,
       (g * 13.37)::numeric::money,
       make_interval(0, g % 14, 0, g % 40, g % 30, g % 60, g * 0.123),
       time '00:00' + g * interval '4 minutes 47.1234 seconds',
       (time '00:00' + g * interval '11 minutes')::timetz,
       round(g * 3.14159265358979 ^ (g % 7 - 3), g % 9),
       (g / 7.0)::float4,
       g::float8 / 3 * 10 ^ (g % 20 - 10),
       (g * 109 % 65536 - 32768)::int2,
       g::bigint * g * g * g * 1009,
       (lpad(to_hex(g), 8, '0') || '-0000-7000-8000-' || lpad(to_hex(g * 31), 12, '0'))::uuid,
       (enum_range(NULL::size))[1 + g % 6],
       CASE WHEN g % 10 = 0 THEN '{}'::int[] WHEN g % 10 = 1 THEN ('[' || g % 3 || ':' || g % 3 + 1 || ']={1,2}')::int[]
            ELSE ARRAY[g, g % 7, NULL] END,
       ROW(g, g % 3, CASE WHEN g % 4 = 0 THEN NULL ELSE -g END)::point3,
       int8range(g * 1000, g * 1000 + g % 13 * 100),
       datemultirange(daterange(date '2024-01-01' + g, date '2024-01-01' + g + g % 9), daterange(date '2025-01-01' + g, NULL))
FROM generate_series(1, 300) g;

INSERT INTO misc (id) VALUES (1001);
INSERT INTO misc VALUES (1002, 0, 0, '0/0', '0', '(0,0)', '', '', B'', '0', '0', '00:00', '00:00+00', 0, 0, 0, 0, 0,
                         '00000000-0000-0000-0000-000000000000', 'tiny', '{}', '(,,)', 'empty', '{}'),
                        (1003, 'pg_catalog.pg_proc', 'double precision[]', 'FFFFFFFF/FFFFFFFF', '18446744073709551615',
                         '(4294967295,65535)', '\377', repeat('z', 63), B'1111111111111111111111111111111111111111',
                         '92233720368547758.07', '178000000 years', '23:59:59.999', '24:00:00-15:59', 'Infinity',
                         'Infinity', '1.7976931348623157e308', 32767, 9223372036854775807, 'ffffffff-ffff-ffff-ffff-ffffffffffff',
                         'enormous', '[-5:-4][1:2]={{1,2},{3,4}}', '(2147483647,-2147483648,0)', '(,)', '{(,)}'),
                        (1004, NULL, NULL, '1/0', '1', '(1,1)', 'a', 'a', B'1', '-92233720368547758.08', '-infinity',
                         '12:00:00.0005', '12:00+14', 'NaN', '-0', 'NaN', -32768, -9223372036854775808,
                         '017f22e2-79b0-7cc3-98c4-dc0c0c07398f', 'small', '{NULL}', '(,1,)', '[-9223372036854775808,0)',
                         '{[-infinity,2024-01-01), [2025-01-01,infinity]}');

SELECT * FROM misc WHERE id <= 5 OR id % 61 = 0 OR id > 1000 ORDER BY id;

--@ binary
SELECT * FROM misc WHERE id <= 5 OR id % 61 = 0 OR id > 1000 ORDER BY id;

--@ bind 2000 refs int4 '1/2' 77 '(3,4)' q nm 1011 '$5.25' '1 day 02:00' '12:34:56.7895' '01:02+03' 1.50 0.25 1e-5 -5 42 '017f22e2-79b0-7cc3-98c4-dc0c0c07398f' medium '{1,2}' '(1,2,3)' '[1,5)' '{[2024-01-01,2024-02-01)}'
INSERT INTO misc VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24) RETURNING *;

--@ binary
--@ bind 2001 bits 'numeric(10,2)' '0/FF' 9 '(9,9)' z zz 1 '-$0.01' 'P1Y' '23:59:59.9999' '23:59:59.9999-01' NaN -Infinity 5e-324 32767 -1 'c232ab00-9414-11ec-b3c8-9f6bdeced846' tiny '[0:1]={5,6}' '(,,9)' empty '{}'
INSERT INTO misc VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24) RETURNING *;

CREATE TABLE misc_copy (LIKE misc);
CREATE VIEW misc_diff AS
    (SELECT 'missing' AS side, src.id, src::text AS v FROM misc src EXCEPT SELECT 'missing', dst.id, dst::text FROM misc_copy dst)
    UNION ALL
    (SELECT 'extra', dst.id, dst::text FROM misc_copy dst EXCEPT SELECT 'extra', src.id, src::text FROM misc src);

COPY (SELECT * FROM misc WHERE id % 75 = 0 OR id > 1000 ORDER BY id) TO STDOUT;
COPY (SELECT id, lsn, m, iv, n, f8, arr, pt, mr FROM misc WHERE id % 100 = 0 OR id > 1001 ORDER BY id) TO STDOUT (FORMAT csv, HEADER);

COPY misc TO '@RUN@/misc.txt';
COPY misc_copy FROM '@RUN@/misc.txt';
SELECT side, id FROM misc_diff ORDER BY side, id;

TRUNCATE misc_copy;
COPY misc TO '@RUN@/misc.csv' (FORMAT csv, HEADER, FORCE_QUOTE *);
COPY misc_copy FROM '@RUN@/misc.csv' (FORMAT csv, HEADER);
SELECT side, id FROM misc_diff ORDER BY side, id;

TRUNCATE misc_copy;
COPY misc TO '@RUN@/misc.bin' (FORMAT binary);
COPY misc_copy FROM '@RUN@/misc.bin' (FORMAT binary);
SELECT side, id FROM misc_diff ORDER BY side, id;
SELECT count(*), count(*) FILTER (WHERE m.n = c.n), count(*) FILTER (WHERE m.f8 = c.f8),
       count(*) FILTER (WHERE m.iv = c.iv), count(*) FILTER (WHERE m.arr = c.arr), count(*) FILTER (WHERE m.mr = c.mr)
FROM misc m JOIN misc_copy c USING (id);

--@ error 22007
COPY misc_copy (id, iv) FROM STDIN;
3001	1 day
3002	1 fortnight
\.

--@ error 22003
COPY misc_copy (id, i2) FROM STDIN (FORMAT csv);
3003,32767
3004,32768
\.

-- Indexes on these types, each compared with a sequential scan.
SET max_parallel_maintenance_workers = 0;
CREATE INDEX misc_iv ON misc (iv);
CREATE INDEX misc_n ON misc USING hash (n);
CREATE INDEX misc_lsn_brin ON misc USING brin (lsn) WITH (pages_per_range = 1);
CREATE INDEX misc_x8 ON misc (x8);
CREATE INDEX misc_t ON misc (t);
CREATE INDEX misc_m ON misc (m);
CREATE INDEX misc_bv ON misc (bv);
CREATE INDEX misc_u ON misc (u);
CREATE INDEX misc_rg_gist ON misc USING gist (rg);
CREATE INDEX misc_mr_gist ON misc USING gist (mr);
CREATE INDEX misc_arr_gin ON misc USING gin (arr);
CREATE INDEX misc_pt ON misc (pt);
ANALYZE misc;

CREATE VIEW misc_questions AS
    SELECT 'iv' AS q, id FROM misc WHERE iv BETWEEN '1 mon' AND '3 mons 10 days'
    UNION ALL SELECT 'n', id FROM misc WHERE n = 3
    UNION ALL SELECT 'lsn', id FROM misc WHERE lsn > '100/0'
    UNION ALL SELECT 'x8', id FROM misc WHERE x8 < '200000000000'
    UNION ALL SELECT 't', id FROM misc WHERE t BETWEEN '(10,1)' AND '(12,3)'
    UNION ALL SELECT 'm', id FROM misc WHERE m > '$3,000'
    UNION ALL SELECT 'bv', id FROM misc WHERE bv < B'0001'
    UNION ALL SELECT 'u', id FROM misc WHERE u > '00000080-0000-7000-8000-000000000000'
    UNION ALL SELECT 'rg', id FROM misc WHERE rg && int8range(50000, 52000)
    UNION ALL SELECT 'mr', id FROM misc WHERE mr @> date '2024-03-15'
    UNION ALL SELECT 'arr', id FROM misc WHERE arr @> '{3}'
    UNION ALL SELECT 'pt', id FROM misc WHERE pt > ROW(250, 0, 0)::point3;

CREATE TABLE misc_seq AS SELECT * FROM misc_questions ORDER BY q, id;
SELECT q, count(*), sum(id) FROM misc_seq GROUP BY q ORDER BY q;
SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM misc WHERE iv BETWEEN '1 mon' AND '3 mons 10 days';
EXPLAIN (COSTS OFF) SELECT id FROM misc WHERE n = 3;
EXPLAIN (COSTS OFF) SELECT id FROM misc WHERE lsn > '100/0';
EXPLAIN (COSTS OFF) SELECT id FROM misc WHERE mr @> date '2024-03-15';
CREATE TABLE misc_idx AS SELECT * FROM misc_questions ORDER BY q, id;
RESET enable_seqscan;
(SELECT * FROM misc_seq EXCEPT SELECT * FROM misc_idx) UNION ALL (SELECT * FROM misc_idx EXCEPT SELECT * FROM misc_seq);

SELECT id, iv FROM misc ORDER BY iv DESC NULLS LAST, id LIMIT 6;
SELECT id, n FROM misc ORDER BY n DESC NULLS LAST, id LIMIT 6;

-- The GiST and SP-GiST indexes grow by insertion and their pages depend on a
-- random tie-break: rebuild them last.
REINDEX INDEX bookings_during_excl;
REINDEX INDEX bookings_spans_gist;
REINDEX INDEX bookings_during_spgist;
REINDEX INDEX misc_rg_gist;
REINDEX INDEX misc_mr_gist;
