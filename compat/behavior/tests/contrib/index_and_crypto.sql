-- Index access methods and operator classes from contrib (btree_gin,
-- btree_gist, bloom), pgcrypto, uuid generation, tablefunc, intagg, and the
-- trigger modules (tcn, autoinc, insert_username, moddatetime, refint).
-- Random output (gen_salt, gen_random_bytes, gen_random_uuid, pgp
-- encryption, normal_rand) is shown only by its length, format, or what
-- decrypting it gives back; the current time written by moddatetime is
-- never shown and is overwritten before the end.

CREATE VIEW ext_members AS
SELECT e.extname, (pg_identify_object(d.classid, d.objid, d.objsubid)).type AS kind,
       pg_describe_object(d.classid, d.objid, d.objsubid) AS member
FROM pg_depend d JOIN pg_extension e ON d.refclassid = 'pg_extension'::regclass AND d.refobjid = e.oid
WHERE d.deptype = 'e';

SELECT name, version, installed, superuser, trusted, relocatable, schema, requires
FROM pg_available_extension_versions
WHERE name IN ('btree_gin', 'btree_gist', 'bloom', 'pgcrypto', 'tablefunc', 'intagg', 'tcn', 'autoinc',
               'insert_username', 'moddatetime', 'refint')
ORDER BY name, version;

-- btree_gist has no script for its old versions, only updates from them.
--@ error 22023
CREATE EXTENSION btree_gist VERSION '1.7';

CREATE EXTENSION btree_gin VERSION '1.0';
CREATE EXTENSION pgcrypto VERSION '1.3';
SELECT extname, kind, count(*) FROM ext_members GROUP BY 1, 2 ORDER BY 1, 2;
ALTER EXTENSION btree_gin UPDATE TO '1.2';
SELECT extname, kind, count(*) FROM ext_members GROUP BY 1, 2 ORDER BY 1, 2;
ALTER EXTENSION btree_gin UPDATE;
ALTER EXTENSION pgcrypto UPDATE;

CREATE EXTENSION btree_gist;
CREATE EXTENSION bloom;
CREATE EXTENSION tablefunc;
CREATE EXTENSION intagg;
CREATE EXTENSION tcn;
CREATE EXTENSION autoinc;
CREATE EXTENSION insert_username;
CREATE EXTENSION moddatetime;
CREATE EXTENSION refint;

SELECT extname, extowner::regrole, extnamespace::regnamespace, extrelocatable, extversion, extconfig, extcondition
FROM pg_extension ORDER BY extname;
SELECT extname, kind, count(*) FROM ext_members GROUP BY 1, 2 ORDER BY 1, 2;
SELECT extname, member FROM ext_members
WHERE extname NOT IN ('btree_gin', 'btree_gist', 'plpgsql') OR kind IN ('operator', 'type', 'access method')
ORDER BY extname, member;
SELECT amname, amtype, amhandler FROM pg_am WHERE amname = 'bloom';

CREATE TYPE tone AS ENUM ('low', 'mid', 'high');

-- One column of every type btree_gin and btree_gist have a class for.
CREATE TABLE ledger (
    id    int PRIMARY KEY,
    i2    int2,
    i4    int4,
    i8    int8,
    f4    float4,
    f8    float8,
    num   numeric,
    cash  money,
    o     oid,
    t     text,
    vc    varchar(20),
    bc    char(4),
    ch    "char",
    nm    name,
    by    bytea,
    bt    bit(8),
    vb    varbit(12),
    d     date,
    tm    time,
    tmz   timetz,
    ts    timestamp,
    tsz   timestamptz,
    iv    interval,
    ip    inet,
    net   cidr,
    mac   macaddr,
    mac8  macaddr8,
    u     uuid,
    b     bool,
    tn    tone
);

INSERT INTO ledger
SELECT g,
       (g * 37 % 2000 - 1000)::int2,
       g * 7919 % 100003 - 50000,
       g::int8 * 2654435761 % 10000000000 - 5000000000,
       (g * 1.25)::float4 / 3,
       g * 2.5 / 7,
       round(g * 1234.5678 / 9, 3),
       (g * 3.33)::numeric::money,
       (g * 101)::oid,
       'text ' || lpad((g * 13 % 300)::text, 3, '0'),
       'v' || g % 40,
       chr(65 + g % 26) || 'x',
       chr(97 + g % 26)::"char",
       ('n_' || g % 50)::name,
       decode(lpad(to_hex(g * 2654435 % 16777216), 6, '0'), 'hex'),
       (g % 256)::bit(8),
       substring(((g * 40503) % 4096)::bit(12) FROM 1 FOR 1 + g % 12),
       date '2024-01-01' + g * 3,
       time '00:00' + g * interval '4 minutes 47 seconds',
       (time '06:00' + g * interval '3 minutes')::timetz,
       timestamp '2024-01-01 00:00' + g * interval '5 hours 3 minutes',
       timestamptz '2024-06-30 12:00+00' - g * interval '1 day 7 minutes',
       g * interval '2 hours 3 seconds' - interval '100 hours',
       ('10.' || g % 7 || '.' || g % 256 || '.' || (g * 3) % 256)::inet,
       ('10.' || g % 7 || '.0.0/16')::cidr,
       lpad(to_hex(g * 9973 + 1), 12, '0')::macaddr,
       lpad(to_hex(g::bigint * 131071 * 65537), 16, '0')::macaddr8,
       md5(g::text)::uuid,
       g % 3 = 0,
       (enum_range(NULL::tone))[1 + g % 3]
FROM generate_series(1, 300) g;

INSERT INTO ledger (id) VALUES (1001);
INSERT INTO ledger VALUES
(1002, -32768, -2147483648, -9223372036854775808, '-Infinity', '-Infinity', '-1e100', '-92233720368547758.08', 0,
 '', '', '', '', '', '', B'00000000', B'', '-infinity', '00:00', '00:00+14', '-infinity', '-infinity', '-178000000 years',
 '0.0.0.0', '0.0.0.0/0', '00:00:00:00:00:00', '00:00:00:00:00:00:00:00', '00000000-0000-0000-0000-000000000000', false, 'low'),
(1003, 32767, 2147483647, 9223372036854775807, 'Infinity', 'Infinity', 'NaN', '92233720368547758.07', 4294967295,
 repeat('long text ', 300), repeat('z', 20), 'ZZZZ', '~', repeat('n', 63), decode(repeat('ff', 2000), 'hex'), B'11111111',
 B'111111111111', 'infinity', '24:00', '24:00-15:59', 'infinity', 'infinity', '178000000 years', '255.255.255.255',
 '255.255.255.255/32', 'ff:ff:ff:ff:ff:ff', 'ff:ff:ff:ff:ff:ff:ff:ff', 'ffffffff-ffff-ffff-ffff-ffffffffffff', true, 'high'),
(1004, 0, 0, 0, '-0', 'NaN', '0.000000000000000000001', 0, 1, 'Ωμέγα 😀 straße', 'ünï', 'ß', 'ß', 'Ωμέγα', '\x00',
 B'10101010', B'1', '2000-02-29', '12:34:56.789', '12:34:56.789+05:30', '2000-02-29 12:34:56.789', '2000-02-29 12:34:56.789+00',
 '1 year 2 mons 3 days 04:05:06.789', '::1', '2001:db8::/32', '08:00:2b:01:02:03', '08:00:2b:01:02:03:04:05',
 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11', NULL, 'mid');

SELECT * FROM ledger WHERE id % 50 = 0 OR id > 1000 AND id <> 1003 ORDER BY id;

--@ binary
SELECT * FROM ledger WHERE id % 75 = 0 OR id IN (1001, 1002, 1004) ORDER BY id;

-- btree_gin: every class in a few multicolumn GIN indexes.
SET max_parallel_maintenance_workers = 0;
CREATE INDEX ledger_gin_num ON ledger USING gin (i2, i4, i8, f4, f8, num, cash, o);
CREATE INDEX ledger_gin_text ON ledger USING gin (t, vc, bc, ch, nm, by, bt, vb);
CREATE INDEX ledger_gin_time ON ledger USING gin (d, tm, tmz, ts, tsz, iv);
CREATE INDEX ledger_gin_misc ON ledger USING gin (ip, net, mac, mac8, u, b, tn);

--@ error 42846
CREATE INDEX ledger_gin_bad ON ledger USING gin (id, (i4::float4::int4range));

--@ error 42704
CREATE INDEX ledger_gin_bad ON ledger USING gin (id, (int4range(i4, i4 + 1)));

SELECT i.indexrelid::regclass, i.indclass::regclass[]::text FROM pg_index i
WHERE i.indrelid = 'ledger'::regclass ORDER BY 1::text;

CREATE TABLE answers (q text, id int);
CREATE VIEW questions AS
          SELECT 'i2' AS q, id FROM ledger WHERE i2 BETWEEN -100 AND 100
UNION ALL SELECT 'i2x', id FROM ledger WHERE i2 > 990::int4
UNION ALL SELECT 'i4', id FROM ledger WHERE i4 < -49000
UNION ALL SELECT 'i8', id FROM ledger WHERE i8 >= 4900000000
UNION ALL SELECT 'i4x', id FROM ledger WHERE i4 > 49000::int8
UNION ALL SELECT 'f4', id FROM ledger WHERE f4 > 120
UNION ALL SELECT 'f8', id FROM ledger WHERE f8 <= 0.5
UNION ALL SELECT 'num', id FROM ledger WHERE num BETWEEN 1000 AND 1500
UNION ALL SELECT 'cash', id FROM ledger WHERE cash > '$990'
UNION ALL SELECT 'oid', id FROM ledger WHERE o < 500
UNION ALL SELECT 't', id FROM ledger WHERE t >= 'text 290'
UNION ALL SELECT 'vc', id FROM ledger WHERE vc = 'v7'
UNION ALL SELECT 'bc', id FROM ledger WHERE bc = 'Qx'
UNION ALL SELECT 'ch', id FROM ledger WHERE ch = 'q'
UNION ALL SELECT 'nm', id FROM ledger WHERE nm = 'n_7'
UNION ALL SELECT 'by', id FROM ledger WHERE by < '\x0a'
UNION ALL SELECT 'bt', id FROM ledger WHERE bt > B'11110000'
UNION ALL SELECT 'vb', id FROM ledger WHERE vb = B'1'
UNION ALL SELECT 'd', id FROM ledger WHERE d BETWEEN '2024-03-01' AND '2024-03-15'
UNION ALL SELECT 'dx', id FROM ledger WHERE d < timestamp '2024-01-10 12:00'
UNION ALL SELECT 'tm', id FROM ledger WHERE tm > '23:00'
UNION ALL SELECT 'tmz', id FROM ledger WHERE tmz < '06:10+00'
UNION ALL SELECT 'ts', id FROM ledger WHERE ts BETWEEN '2024-02-01' AND '2024-02-05'
UNION ALL SELECT 'tsz', id FROM ledger WHERE tsz < '2023-07-10'
UNION ALL SELECT 'tsx', id FROM ledger WHERE ts > date '2024-03-30'
UNION ALL SELECT 'iv', id FROM ledger WHERE iv < '-90 hours'
UNION ALL SELECT 'ip', id FROM ledger WHERE ip = '10.3.10.30'
UNION ALL SELECT 'net', id FROM ledger WHERE net = '10.5.0.0/16'
UNION ALL SELECT 'mac', id FROM ledger WHERE mac < '00:00:00:00:10:00'
UNION ALL SELECT 'mac8', id FROM ledger WHERE mac8 > 'ff:00:00:00:00:00:00:00'
UNION ALL SELECT 'u', id FROM ledger WHERE u = md5('42')::uuid
UNION ALL SELECT 'b', id FROM ledger WHERE b AND id < 30
UNION ALL SELECT 'tn', id FROM ledger WHERE tn = 'mid' AND id < 40
UNION ALL SELECT 'tn>', id FROM ledger WHERE tn > 'mid';

CREATE FUNCTION check_answers() RETURNS TABLE (side text, q text, id int) LANGUAGE sql
BEGIN ATOMIC
    (SELECT 'index only', a.q, a.id FROM answers a EXCEPT SELECT 'index only', s.q, s.id FROM questions s)
    UNION ALL
    (SELECT 'seqscan only', s.q, s.id FROM questions s EXCEPT SELECT 'seqscan only', a.q, a.id FROM answers a)
    ORDER BY 1, 2, 3;
END;

ANALYZE ledger;
SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM ledger WHERE i2 BETWEEN -100 AND 100;
EXPLAIN (COSTS OFF) SELECT id FROM ledger WHERE i2 > 990::int4;
EXPLAIN (COSTS OFF) SELECT id FROM ledger WHERE t >= 'text 290';
EXPLAIN (COSTS OFF) SELECT id FROM ledger WHERE d < timestamp '2024-01-10 12:00';
EXPLAIN (COSTS OFF) SELECT id FROM ledger WHERE tn > 'mid';
EXPLAIN (COSTS OFF) SELECT id FROM ledger WHERE mac8 > 'ff:00:00:00:00:00:00:00' AND u = md5('42')::uuid;
INSERT INTO answers SELECT * FROM questions ORDER BY q, id;
SELECT q, count(*), array_agg(id ORDER BY id) FROM answers GROUP BY q ORDER BY q;
RESET enable_seqscan;
SET enable_bitmapscan = off;
SELECT * FROM check_answers();
RESET enable_bitmapscan;

-- btree_gist: every class in multicolumn GiST indexes (sorted builds), then
-- the same questions.
DROP INDEX ledger_gin_num, ledger_gin_text, ledger_gin_time, ledger_gin_misc;
CREATE INDEX ledger_gist_num ON ledger USING gist (i2, i4, i8, f4, f8, num, cash, o);
CREATE INDEX ledger_gist_text ON ledger USING gist (t, vc, bc, by, bt, vb);

-- Infinite dates cannot be subtracted, and the date class's penalty does.
--@ error 22008
CREATE INDEX ledger_gist_time ON ledger USING gist (d, tm, tmz, ts, tsz, iv);
UPDATE ledger SET d = CASE id WHEN 1002 THEN date '4713-01-01 BC' ELSE date '5874897-12-31' END WHERE id IN (1002, 1003);
CREATE INDEX ledger_gist_time ON ledger USING gist (d, tm, tmz, ts, tsz, iv);
CREATE INDEX ledger_gist_misc ON ledger USING gist (ip inet_ops, net inet_ops, mac, mac8, u, b, tn);

--@ error 42704
CREATE INDEX ledger_gist_bad ON ledger USING gist (ch);

--@ error 42704
CREATE INDEX ledger_gist_bad ON ledger USING gist (nm);

SET enable_seqscan = off;
SET enable_bitmapscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM ledger WHERE i4 < -49000;
EXPLAIN (COSTS OFF) SELECT id FROM ledger WHERE ts BETWEEN '2024-02-01' AND '2024-02-05';
EXPLAIN (COSTS OFF) SELECT id FROM ledger WHERE ip = '10.3.10.30';
TRUNCATE answers;
INSERT INTO answers SELECT * FROM questions ORDER BY q, id;
SELECT q, count(*) FROM answers GROUP BY q ORDER BY q;
RESET enable_bitmapscan;
RESET enable_seqscan;
SET enable_indexscan = off;
SET enable_bitmapscan = off;
SELECT * FROM check_answers();
RESET enable_indexscan;
RESET enable_bitmapscan;

-- Nearest neighbours with btree_gist's distance operators.
SET enable_seqscan = off;
SET enable_bitmapscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM ledger ORDER BY i4 <-> 1000, id LIMIT 5;
SELECT id, i2, i2 <-> 5::int2 FROM ledger ORDER BY i2 <-> 5::int2, id LIMIT 6;
SELECT id, i4, i4 <-> 1000 FROM ledger ORDER BY i4 <-> 1000, id LIMIT 6;
SELECT id, i8, i8 <-> 0::int8 FROM ledger ORDER BY i8 <-> 0::int8, id LIMIT 6;
SELECT id, f4, f4 <-> 50::float4 FROM ledger ORDER BY f4 <-> 50::float4, id LIMIT 6;
SELECT id, f8, f8 <-> 3.14::float8 FROM ledger ORDER BY f8 <-> 3.14::float8, id LIMIT 6;
SELECT id, cash, cash <-> '$500'::money FROM ledger ORDER BY cash <-> '$500'::money, id LIMIT 6;
SELECT id, o, o <-> 1000::oid FROM ledger ORDER BY o <-> 1000::oid, id LIMIT 6;
SELECT id, d, d <-> '2024-06-01'::date FROM ledger ORDER BY d <-> '2024-06-01'::date, id LIMIT 6;
SELECT id, tm, tm <-> '12:00'::time FROM ledger ORDER BY tm <-> '12:00'::time, id LIMIT 6;
SELECT id, ts, ts <-> '2024-02-14 12:00'::timestamp FROM ledger ORDER BY ts <-> '2024-02-14 12:00'::timestamp, id LIMIT 6;
SELECT id, tsz, tsz <-> '2024-01-01 00:00+00'::timestamptz FROM ledger ORDER BY tsz <-> '2024-01-01 00:00+00'::timestamptz, id LIMIT 6;
SELECT id, iv, iv <-> '1 day'::interval FROM ledger ORDER BY iv <-> '1 day'::interval, id LIMIT 6;
RESET enable_bitmapscan;
RESET enable_seqscan;
SELECT id, i4, i4 <-> 1000 FROM ledger ORDER BY i4 <-> 1000, id LIMIT 6;
SELECT 5::int2 <-> 9::int2, (-2147483647)::int4 <-> 0, 1.5::float4 <-> 'Infinity', '00:00'::time <-> '24:00',
       '1 day'::interval <-> '-1 day', 7::oid <-> 9::oid, 'infinity'::timestamp <-> '2000-01-01'::timestamp;

--@ error 22003
SELECT (-2147483648)::int4 <-> 2147483647;

--@ error 22008
SELECT 'infinity'::date <-> '2000-01-01'::date;

--@ error 22003
SELECT (-9223372036854775808)::int8 <-> 9223372036854775807::int8;

--@ error 22003
SELECT (-32768)::int2 <-> 32767::int2;

--@ error 0A000
SELECT 'x'::gbtreekey8;

-- An exclusion constraint with btree_gist: no two bookings of one room overlap.
CREATE TABLE booking (room int, guest text, during tsrange, EXCLUDE USING gist (room WITH =, during WITH &&));
INSERT INTO booking SELECT g % 10, 'guest ' || g, tsrange(timestamp '2024-01-01' + (g / 10) * interval '1 day',
                                                         timestamp '2024-01-01' + (g / 10 + 1) * interval '1 day')
FROM generate_series(0, 199) g;

--@ error 23P01
INSERT INTO booking VALUES (3, 'late', '[2024-01-05 12:00, 2024-01-06 12:00)');

INSERT INTO booking VALUES (3, 'adjacent', '[2024-01-21, 2024-01-22)');

--@ error 23P01
UPDATE booking SET during = '[2024-01-02 00:00, 2024-01-03 12:00)' WHERE room = 4 AND guest = 'guest 14';

SELECT room, count(*), min(lower(during)), max(upper(during)) FROM booking GROUP BY room ORDER BY room;

-- bloom.
CREATE INDEX ledger_bloom ON ledger USING bloom (i4, t, id) WITH (length = 96, col1 = 3, col2 = 4, col3 = 2);
SELECT reloptions FROM pg_class WHERE relname = 'ledger_bloom';

--@ error 42704
CREATE INDEX ledger_bloom_bad ON ledger USING bloom (f8);

--@ error 22023
CREATE INDEX ledger_bloom_bad ON ledger USING bloom (i4) WITH (length = 5000);

--@ error 22023
CREATE INDEX ledger_bloom_bad ON ledger USING bloom (i4) WITH (col1 = 0);

--@ error 0A000
CREATE UNIQUE INDEX ledger_bloom_bad ON ledger USING bloom (i4);

-- The GiST indexes would be chosen over bloom; take them away for a while.
BEGIN;
DROP INDEX ledger_gist_num, ledger_gist_text;
SET LOCAL enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM ledger WHERE i4 = 7919 * 3 - 50000 AND t = 'text 039';
SELECT id, i4, t FROM ledger WHERE i4 = 7919 * 3 - 50000 AND t = 'text 039';
EXPLAIN (COSTS OFF) SELECT id FROM ledger WHERE t = 'text 100';
SELECT id, t FROM ledger WHERE t = 'text 100' ORDER BY id;
SELECT id FROM ledger WHERE id = 1004 AND t = 'Ωμέγα 😀 straße';
SELECT count(*) FROM ledger WHERE t = '';
ROLLBACK;
SELECT id, t FROM ledger WHERE t = 'text 100' ORDER BY id;

--@ error 42704
CREATE INDEX ledger_bloom_ord ON ledger USING bloom (t text_pattern_ops);

-- pgcrypto: digests against known vectors, then on stored values.
SELECT a, encode(digest('abc', a), 'hex'), encode(digest(''::bytea, a), 'hex')
FROM unnest(ARRAY['md5', 'sha1', 'sha224', 'sha256', 'sha384', 'sha512', 'SHA256', 'sha3-256', 'ripemd160']) a ORDER BY a;

--@ error 22023
SELECT digest('abc', 'md4');

--@ error 22023
SELECT digest('abc', 'no-such-hash');

SELECT a, encode(hmac('The quick brown fox jumps over the lazy dog', 'key', a), 'hex'),
       encode(hmac(''::bytea, ''::bytea, a), 'hex'), encode(hmac('data', repeat('k', 200), a), 'hex')
FROM unnest(ARRAY['md5', 'sha1', 'sha224', 'sha256', 'sha384', 'sha512']) a ORDER BY a;

--@ error 22023
SELECT hmac('data', 'key', 'nope');

SELECT id, encode(digest(t, 'sha256'), 'hex'), encode(digest(by, 'md5'), 'hex'), encode(hmac(t, vc, 'sha1'), 'base64')
FROM ledger WHERE id % 60 = 0 OR id > 1000 ORDER BY id;

SELECT count(DISTINCT digest(t, 'sha1')), count(DISTINCT t), md5(string_agg(encode(digest(by, 'sha512'), 'hex'), '' ORDER BY id))
FROM ledger;

-- crypt with every algorithm, fixed salts.
CREATE TABLE logins (id int PRIMARY KEY, username text, pw text, salt text, hash text);
INSERT INTO logins
SELECT g, 'user' || g, (ARRAY['password', '', 'pässwörd', repeat('long', 40), 'x'])[1 + g % 5],
       s, NULL
FROM generate_series(1, 30) g,
     LATERAL (SELECT (ARRAY['$1$' || substr(md5(g::text), 1, 8),
                            '$2a$04$' || substr(translate(encode(sha256(g::text::bytea), 'base64'), '+=', './'), 1, 22),
                            '_J9..' || substr(translate(md5(g::text), '0123456789abcdef', './0123456789ABC'), 1, 4),
                            substr(translate(md5(g::text), '0123456789abcdef', 'abcdefABCDEF./12'), 1, 2),
                            '$5$rounds=1000$' || substr(md5(g::text), 1, 16),
                            '$6$rounds=1000$' || substr(md5(g::text), 1, 16)])[1 + g % 6] AS s) x;
UPDATE logins SET hash = crypt(pw, salt);
SELECT id, username, pw, salt, hash, crypt(pw, hash) = hash AS verifies, crypt('wrong', hash) = hash AS wrong
FROM logins ORDER BY id;

SELECT crypt('password', '$1$saltsalt'), crypt('password', '$2a$06$abcdefghijklmnopqrstuu'),
       crypt('password', '_J9..salt'), crypt('password', 'ab'), crypt('password', '$5$rounds=1000$saltstring'),
       crypt('password', '$6$saltstring'), crypt('', '$2a$05$CCCCCCCCCCCCCCCCCCCCC.'), crypt('U*U', '$2a$05$CCCCCCCCCCCCCCCCCCCCC.'),
       crypt('password', '$2x$04$abcdefghijklmnopqrstuu'), crypt('password', '$2b$04$abcdefghijklmnopqrstuu');

SELECT crypt('password', '$9$nosuchalgo'), crypt('password', '$5$rounds=999$saltstring');

--@ error 22023
SELECT crypt('password', '$2a$03$abcdefghijklmnopqrstuu');

SELECT a, length(gen_salt(a)), CASE WHEN a <> 'des' THEN substr(gen_salt(a), 1, 3) END, gen_salt(a) ~ '^[$_./0-9A-Za-z=]+$'
FROM unnest(ARRAY['md5', 'bf', 'xdes', 'des', 'sha256crypt', 'sha512crypt']) a ORDER BY a;
SELECT gen_salt('bf', 10) ~ '^\$2a\$10\$[./0-9A-Za-z]{22}$', gen_salt('xdes', 801) ~ '^_J9\.\.',
       gen_salt('sha512crypt', 1234) ~ '^\$6\$rounds=1234\$[./0-9A-Za-z]{16}$', gen_salt('md5') <> gen_salt('md5');
SELECT count(*) FILTER (WHERE crypt(pw, gen_salt('bf', 4)) = crypt(pw, crypt(pw, gen_salt('bf', 4)))) FROM logins WHERE id < 5;
SELECT count(*) FROM logins WHERE crypt(pw, crypt(pw, gen_salt('md5'))) = crypt(pw, crypt(pw, crypt(pw, gen_salt('md5'))));

--@ error 22023
SELECT gen_salt('bf', 3);

--@ error 22023
SELECT gen_salt('xdes', 2);

--@ error 22023
SELECT gen_salt('nope');

--@ error 22023
SELECT gen_salt('md5', 5);

-- Random bytes and UUIDs: only lengths and formats.
SELECT length(gen_random_bytes(1)), length(gen_random_bytes(1024)), gen_random_bytes(16) <> gen_random_bytes(16);

--@ error 39000
SELECT gen_random_bytes(1025);

--@ error 39000
SELECT gen_random_bytes(0);

SELECT public.gen_random_uuid()::text ~ '^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$',
       uuid_extract_version(public.gen_random_uuid()), uuid_extract_version(pg_catalog.gen_random_uuid()),
       uuid_extract_version(uuidv4()), uuid_extract_version(uuidv7()), uuid_extract_timestamp(uuidv4()),
       uuidv7() < uuidv7(), public.gen_random_uuid() <> public.gen_random_uuid();
SELECT uuid_extract_timestamp('017f22e2-79b0-7cc3-98c4-dc0c0c07398f'), uuid_extract_version('017f22e2-79b0-7cc3-98c4-dc0c0c07398f'),
       uuid_extract_timestamp(uuidv7(interval '-1 day')) < uuid_extract_timestamp(uuidv7());
CREATE TABLE tokens (id int PRIMARY KEY, token uuid DEFAULT public.gen_random_uuid(), nonce bytea DEFAULT gen_random_bytes(12));
INSERT INTO tokens (id) SELECT generate_series(1, 50);
SELECT count(DISTINCT token), count(DISTINCT nonce), min(length(nonce)), bool_and(uuid_extract_version(token) = 4) FROM tokens;
-- Random values must not reach the state compared after the test.
DROP TABLE tokens;

-- Raw encryption with every cipher, mode, padding and key length.
SELECT encode(encrypt('\x00112233445566778899aabbccddeeff', '\x000102030405060708090a0b0c0d0e0f', 'aes-ecb/pad:none'), 'hex'),
       encode(encrypt('\x00112233445566778899aabbccddeeff', '\x000102030405060708090a0b0c0d0e0f1011121314151617', 'aes-ecb/pad:none'), 'hex'),
       encode(encrypt('\x00112233445566778899aabbccddeeff', '\x000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f', 'aes-ecb/pad:none'), 'hex');

SELECT m, encode(encrypt('Secret data, 33 bytes long......!', 'sixteen byte key', m), 'hex') AS ct,
       convert_from(decrypt(encrypt('Secret data, 33 bytes long......!', 'sixteen byte key', m), 'sixteen byte key', m), 'UTF8') AS back
FROM unnest(ARRAY['aes', 'aes-ecb', 'aes-cbc', 'aes-cbc/pad:pkcs', 'aes-ecb/pad:pkcs', 'aes-cfb', '3des', '3des-ecb', '3des-cbc']) m ORDER BY m;

SELECT m, encode(encrypt_iv('sixteen bytes!!!', 'k', '\x0102030405060708090a0b0c0d0e0f10', m), 'hex') AS ct,
       convert_from(decrypt_iv(encrypt_iv('sixteen bytes!!!', 'key', 'iv', m), 'key', 'iv', m), 'UTF8') AS back
FROM unnest(ARRAY['aes', 'aes-cbc', 'aes-cbc/pad:none', 'aes-cfb', '3des-cbc', '3des-cbc/pad:none']) m ORDER BY m;

SELECT encode(encrypt('', 'key', 'aes'), 'hex'), encode(encrypt('x', '', 'aes'), 'hex'), encode(encrypt('x', repeat('k', 40)::bytea, 'aes'), 'hex'),
       encode(encrypt(repeat('é', 100)::bytea, 'key', 'aes-cbc'), 'base64');

-- Legacy ciphers that this build's OpenSSL does not provide.
--@ error 39000
SELECT encrypt('data', 'key', 'bf');

--@ error 39000
SELECT encrypt('data', 'key', 'cast5-cbc');

--@ error 39000
SELECT encrypt('data', 'key', 'des');

--@ error 22023
SELECT encrypt('data', 'key', 'nosuch');

--@ error 22023
SELECT encrypt('data', 'key', 'aes-xyz');

--@ error 22023
SELECT encrypt('data', 'key', 'aes/pad:zero');

--@ error 39000
SELECT encrypt_iv('plain', 'key', 'iv', 'aes-cbc/pad:none');

--@ error 39000
SELECT encrypt('not a multiple', 'key', 'aes-cbc/pad:none');

--@ error 39000
SELECT decrypt('\x0011', 'key', 'aes');

--@ error 39000
SELECT decrypt(encrypt('data', 'key', 'aes'), 'wrong key', 'aes');

SELECT id, encode(encrypt(convert_to(t, 'UTF8'), ('k' || id)::bytea, 'aes'), 'hex') AS ct FROM ledger WHERE id % 70 = 0 OR id = 1004 ORDER BY id;
SELECT count(*) FILTER (WHERE convert_from(decrypt(encrypt(convert_to(t, 'UTF8'), ('k' || id)::bytea, 'aes'), ('k' || id)::bytea, 'aes'), 'UTF8') = t),
       count(t)
FROM ledger;

-- ASCII armor, with and without headers.
SELECT armor('\x'), armor('abc'), armor('\x00ff'::bytea, ARRAY['Comment', 'Version'], ARRAY['made in a test', '1']);
SELECT dearmor(armor('round trip')), convert_from(dearmor(armor(convert_to('ünï', 'UTF8'), '{X}', '{y}')), 'UTF8');
SELECT * FROM pgp_armor_headers(armor('x', ARRAY['Comment', 'Comment', 'Hash'], ARRAY['one', 'two: colon', 'SHA1']));
SELECT * FROM pgp_armor_headers('-----BEGIN PGP MESSAGE-----
Version: GnuPG v1
Comment: second

aGVsbG8=
=4+Bo
-----END PGP MESSAGE-----
');

--@ error 2202E
SELECT armor('x', ARRAY['a', 'b'], ARRAY['only one']);

SELECT armor('x', ARRAY['bad:key'], ARRAY['v']);

--@ error 22023
SELECT armor('x', ARRAY['k'], ARRAY[E'multi\nline']);

--@ error 39000
SELECT dearmor('not armored at all');

--@ error 39000
SELECT dearmor('-----BEGIN PGP MESSAGE-----

aGVsbG8=
=AAAA
-----END PGP MESSAGE-----
');

-- PGP, symmetric: fixed messages from known keys, with each cipher, MDC,
-- hash and S2K mode.  All say "Secret message.".
CREATE TABLE pgp_messages (id int PRIMARY KEY, label text, pw text, opts text, armored text);
CREATE TABLE pgp_keys (id int PRIMARY KEY, name text, pubkey text, seckey text);
CREATE TABLE pgp_pub_messages (id int PRIMARY KEY, data text);

INSERT INTO pgp_messages VALUES
(1, 'dat1.blowfish.sha1.mdc.s2k3.z0', 'foobar', '', '
-----BEGIN PGP MESSAGE-----
Comment: dat1.blowfish.sha1.mdc.s2k3.z0

jA0EBAMCfFNwxnvodX9g0jwB4n4s26/g5VmKzVab1bX1SmwY7gvgvlWdF3jKisvS
yA6Ce1QTMK3KdL2MPfamsTUSAML8huCJMwYQFfE=
=JcP+
-----END PGP MESSAGE-----
'),
(2, 'dat1.aes.sha1.mdc.s2k3.z0', 'foobar', '', '
-----BEGIN PGP MESSAGE-----
Comment: dat1.aes.sha1.mdc.s2k3.z0

jA0EBwMCci97v0Q6Z0Zg0kQBsVf5Oe3iC+FBzUmuMV9KxmAyOMyjCc/5i8f1Eest
UTAsG35A1vYs02VARKzGz6xI2UHwFUirP+brPBg3Ee7muOx8pA==
=XtrP
-----END PGP MESSAGE-----
'),
(3, 'dat1.aes192.sha1.mdc.s2k3.z0', 'foobar', '', '
-----BEGIN PGP MESSAGE-----
Comment: dat1.aes192.sha1.mdc.s2k3.z0

jA0ECAMCI7YQpWqp3D1g0kQBCjB7GlX7+SQeXNleXeXQ78ZAPNliquGDq9u378zI
5FPTqAhIB2/2fjY8QEIs1ai00qphjX2NitxV/3Wn+6dufB4Q4g==
=rCZt
-----END PGP MESSAGE-----
'),
(4, 'dat1.aes256.sha1.mdc.s2k3.z0', 'foobar', '', '
-----BEGIN PGP MESSAGE-----
Comment: dat1.aes256.sha1.mdc.s2k3.z0

jA0ECQMC4f/5djqCC1Rg0kQBTHEPsD+Sw7biBsM2er3vKyGPAQkuTBGKC5ie7hT/
lceMfQdbAg6oTFyJpk/wH18GzRDphCofg0X8uLgkAKMrpcmgog==
=fB6S
-----END PGP MESSAGE-----
'),
(5, 'dat1.aes.sha1.nomdc.s2k3.z0', 'foobar', '', '
-----BEGIN PGP MESSAGE-----
Comment: dat1.aes.sha1.nomdc.s2k3.z0

jA0EBwMCnv07rlXqWctgyS2Dm2JfOKCRL4sLSLJUC8RS2cH7cIhKSuLitOtyquB+
u9YkgfJfsuRJmgQ9tmo=
=60ui
-----END PGP MESSAGE-----
'),
(6, 'dat1.aes.md5.mdc.s2k3.z0', 'foobar', '', '
-----BEGIN PGP MESSAGE-----
Comment: dat1.aes.md5.mdc.s2k3.z0

jA0EBwMClrXXtOXetohg0kQBn0Kl1ymevQZRHkdoYRHgzCwSQEiss7zYff2UNzgO
KyRrHf7zEBuZiZ2AG34jNVMOLToj1jJUg5zTSdecUzQVCykWTA==
=NyLk
-----END PGP MESSAGE-----
'),
(7, 'dat1.aes.sha1.mdc.s2k0.z0', 'foobar', '', '
-----BEGIN PGP MESSAGE-----
Comment: dat1.aes.sha1.mdc.s2k0.z0

jAQEBwAC0kQBKTaLAKE3xzps+QIZowqRNb2eAdzBw2LxEW2YD5PgNlbhJdGg+dvw
Ah9GXjGS1TVALzTImJbz1uHUZRfhJlFbc5yGQw==
=YvkV
-----END PGP MESSAGE-----
'),
(8, 'dat1.aes.sha1.mdc.s2k1.z0', 'foobar', '', '
-----BEGIN PGP MESSAGE-----
Comment: dat1.aes.sha1.mdc.s2k1.z0

jAwEBwEC/QTByBLI3b/SRAHPxKzI6SZBo5lAEOD+EsvKQWO4adL9tDY+++Iqy1xK
4IaWXVKEj9R2Lr2xntWWMGZtcKtjD2lFFRXXd9dZp1ZThNDz
=dbXm
-----END PGP MESSAGE-----
'),
(9, 'dat1.aes192.sha1.mdc.s2k0.z0', 'foobar', '', '
-----BEGIN PGP MESSAGE-----
Comment: dat1.aes192.sha1.mdc.s2k0.z0

jAQECAAC0kQBBDnQWkgsx9YFaqDfWmpsiyAJ6y2xG/sBvap1dySYEMuZ+wJTXQ9E
Cr3i2M7TgVZ0M4jp4QL0adG1lpN5iK7aQeOwMw==
=cg+i
-----END PGP MESSAGE-----
'),
(10, 'dat1.aes256.sha1.mdc.s2k1.z0', 'foobar', '', '
-----BEGIN PGP MESSAGE-----
Comment: dat1.aes256.sha1.mdc.s2k1.z0

jAwECQECKHhrou7ZOIXSRAHWIVP+xjVQcjAVBTt+qh9SNzYe248xFTwozkwev3mO
+KVJW0qhk0An+Y2KF99/bYFl9cL5D3Tl43fC8fXGl3x3m7pR
=SUrU
-----END PGP MESSAGE-----
'),
(11, 'dat1.aes.sha1.mdc.s2k3.z0', '0123456789abcdefghij2jk4h5g2j54khg23h54g2kh54g2khj54g23hj54', '', '
-----BEGIN PGP MESSAGE-----
Comment: dat1.aes.sha1.mdc.s2k3.z0

jA0EBwMCBDvYuS990iFg0kQBW31UK5OiCjWf5x6KJ8qNNT2HZWQCjCBZMU0XsOC6
CMxFKadf144H/vpoV9GA0f22keQgCl0EsTE4V4lweVOPTKCMJg==
=gWDh
-----END PGP MESSAGE-----
'),
(12, 'dat1.aes.sha1.mdc.s2k3.z0', 'x', '', '
-----BEGIN PGP MESSAGE-----
Comment: dat1.aes.sha1.mdc.s2k3.z0

jA0EBwMCqXbFafC+ofVg0kQBejyiPqH0QMERVGfmPOjtAxvyG5KDIJPYojTgVSDt
FwsDabdQUz5O7bgNSnxfmyw1OifGF+W2bIn/8W+0rDf8u3+O+Q==
=OxOF
-----END PGP MESSAGE-----
'),
(13, 'dat2.aes.sha1.mdc.s2k3.z0', '0123456789abcdefghij', '', '
-----BEGIN PGP MESSAGE-----
Comment: dat2.aes.sha1.mdc.s2k3.z0

jA0EBwMCvdpDvidNzMxg0jUBvj8eS2+1t/9/zgemxvhtc0fvdKGGbjH7dleaTJRB
SaV9L04ky1qECNDx3XjnoKLC+H7IOQ==
=Fxen
-----END PGP MESSAGE-----
'),
(14, 'dat3.aes.sha1.mdc.s2k3.z0', '0123456789abcdefghij', '', '
-----BEGIN PGP MESSAGE-----
Comment: dat3.aes.sha1.mdc.s2k3.z0

jA0EBwMCxQvxJZ3G/HRg0lgBeYmTa7/uDAjPyFwSX4CYBgpZWVn/JS8JzILrcWF8
gFnkUKIE0PSaYFp+Yi1VlRfUtRQ/X/LYNGa7tWZS+4VQajz2Xtz4vUeAEiYFYPXk
73Hb8m1yRhQK
=ivrD
-----END PGP MESSAGE-----
'),
(15, 'crlf mess', 'key', 'convert-crlf=0', '
-----BEGIN PGP MESSAGE-----
Comment: crlf mess

ww0ECQMCt7VAtby6l4Bi0lgB5KMIZiiF/b3CfMfUyY0eDncsGXtkbu1X+l9brjpMP8eJnY79Amms
a3nsOzKTXUfS9VyaXo8IrncM6n7fdaXpwba/3tNsAhJG4lDv1k4g9v8Ix2dfv6Rs
=mBP9
-----END PGP MESSAGE-----
'),
(16, 'crlf mess', 'key', 'convert-crlf=1', '
-----BEGIN PGP MESSAGE-----
Comment: crlf mess

ww0ECQMCt7VAtby6l4Bi0lgB5KMIZiiF/b3CfMfUyY0eDncsGXtkbu1X+l9brjpMP8eJnY79Amms
a3nsOzKTXUfS9VyaXo8IrncM6n7fdaXpwba/3tNsAhJG4lDv1k4g9v8Ix2dfv6Rs
=mBP9
-----END PGP MESSAGE-----
'),
(17, 'wrong-key sample', 'wrong-key', 'debug=1', '
-----BEGIN PGP MESSAGE-----

ww0EBwMCxf8PTrQBmJdl0jcB6y2joE7GSLKRv7trbNsF5Z8ou5NISLUg31llVH/S0B2wl4bvzZjV
VsxxqLSPzNLAeIspJk5G
=mSd/
-----END PGP MESSAGE-----
');

INSERT INTO pgp_keys (id, name, pubkey, seckey) VALUES
(1, 'elg1024', '
-----BEGIN PGP PUBLIC KEY BLOCK-----
Version: GnuPG v1.4.1 (GNU/Linux)

mQGiBELIIUgRBACp401L6jXrLB28c3YA4sM3OJKnxM1GT9YTkWyE3Vyte65H8WU9
tGPBX7OMuaX5eGZ84LFUGvaP0k7anfmXcDkCO3P9GgL+ro/dS2Ps/vChQPZqHaxE
xpKDUt47B7DGdRJrC8DRnIR4wbSyQA6ma3S1yFqC5pJhSs+mqf9eExOjiwCgntth
klRxIYw352ZX9Ov9oht/p/ED/1Xi4PS+tkXVvyIw5aZfa61bT6XvDkoPI0Aj3GE5
YmCHJlKA/IhEr8QJOLV++5VEv4l6KQ1/DFoJzoNdr1AGJukgTc6X/WcQRzfQtUic
PHQme5oAWoHa6bVQZOwvbJh3mOXDq/Tk/KF22go8maM44vMn4bvv+SBbslviYLiL
jZJ1A/9JXF1esNq+X9HehJyqHHU7LEEf/ck6zC7o2erM3/LZlZuLNPD2cv3oL3Nv
saEgcTSZl+8XmO8pLmzjKIb+hi70qVx3t2IhMqbb4B/dMY1Ck62gPBKa81/Wwi7v
IsEBQLEtyBmGmI64YpzoRNFeaaF9JY+sAKqROqe6dLjJ7vebQLQfRWxnYW1hbCAx
MDI0IDx0ZXN0QGV4YW1wbGUub3JnPoheBBMRAgAeBQJCyCFIAhsDBgsJCAcDAgMV
AgMDFgIBAh4BAheAAAoJEBwpvA0YF3NkOtsAniI9W2bC3CxARTpYrev7ihreDzFc
AJ9WYLQxDQAi5Ec9AQoodPkIagzZ4LkBDQRCyCFKEAQAh5SNbbJMAsJ+sQbcWEzd
ku8AdYB5zY7Qyf9EOvn0g39bzANhxmmb6gbRlQN0ioymlDwraTKUAfuCZgNcg/0P
sxFGb9nDcvjIV8qdVpnq1PuzMFuBbmGI6weg7Pj01dlPiO0wt1lLX+SubktqbYxI
+h31c3RDZqxj+KAgxR8YNGMAAwYD+wQs2He1Z5+p4OSgMERiNzF0acZUYmc0e+/9
6gfL0ft3IP+SSFo6hEBrkKVhZKoPSSRr5KpNaEobhdxsnKjUaw/qyoaFcNMzb4sF
k8wq5UlCkR+h72u6hv8FuleCV8SJUT1U2JjtlXJR2Pey9ifh8rZfu57UbdwdHa0v
iWc4DilhiEkEGBECAAkFAkLIIUoCGwwACgkQHCm8DRgXc2TtrwCfdPom+HlNVE9F
ig3hGY1Rb4NEk1gAn1u9IuQB+BgDP40YHHz6bKWS/x80
=RWci
-----END PGP PUBLIC KEY BLOCK-----
', '
-----BEGIN PGP PRIVATE KEY BLOCK-----
Version: GnuPG v1.4.1 (GNU/Linux)

lQG7BELIIUgRBACp401L6jXrLB28c3YA4sM3OJKnxM1GT9YTkWyE3Vyte65H8WU9
tGPBX7OMuaX5eGZ84LFUGvaP0k7anfmXcDkCO3P9GgL+ro/dS2Ps/vChQPZqHaxE
xpKDUt47B7DGdRJrC8DRnIR4wbSyQA6ma3S1yFqC5pJhSs+mqf9eExOjiwCgntth
klRxIYw352ZX9Ov9oht/p/ED/1Xi4PS+tkXVvyIw5aZfa61bT6XvDkoPI0Aj3GE5
YmCHJlKA/IhEr8QJOLV++5VEv4l6KQ1/DFoJzoNdr1AGJukgTc6X/WcQRzfQtUic
PHQme5oAWoHa6bVQZOwvbJh3mOXDq/Tk/KF22go8maM44vMn4bvv+SBbslviYLiL
jZJ1A/9JXF1esNq+X9HehJyqHHU7LEEf/ck6zC7o2erM3/LZlZuLNPD2cv3oL3Nv
saEgcTSZl+8XmO8pLmzjKIb+hi70qVx3t2IhMqbb4B/dMY1Ck62gPBKa81/Wwi7v
IsEBQLEtyBmGmI64YpzoRNFeaaF9JY+sAKqROqe6dLjJ7vebQAAAnj4i4st+s+C6
WKTIDcL1Iy0Saq8lCp60H0VsZ2FtYWwgMTAyNCA8dGVzdEBleGFtcGxlLm9yZz6I
XgQTEQIAHgUCQsghSAIbAwYLCQgHAwIDFQIDAxYCAQIeAQIXgAAKCRAcKbwNGBdz
ZDrbAJ9cp6AsjOhiLxwznsMJheGf4xkH8wCfUPjMCLm4tAEnyYn2hDNt7CB8B6Kd
ATEEQsghShAEAIeUjW2yTALCfrEG3FhM3ZLvAHWAec2O0Mn/RDr59IN/W8wDYcZp
m+oG0ZUDdIqMppQ8K2kylAH7gmYDXIP9D7MRRm/Zw3L4yFfKnVaZ6tT7szBbgW5h
iOsHoOz49NXZT4jtMLdZS1/krm5Lam2MSPod9XN0Q2asY/igIMUfGDRjAAMGA/sE
LNh3tWefqeDkoDBEYjcxdGnGVGJnNHvv/eoHy9H7dyD/kkhaOoRAa5ClYWSqD0kk
a+SqTWhKG4XcbJyo1GsP6sqGhXDTM2+LBZPMKuVJQpEfoe9ruob/BbpXglfEiVE9
VNiY7ZVyUdj3svYn4fK2X7ue1G3cHR2tL4lnOA4pYQAA9030E4u2ZKOfJBpUM+EM
m9VmsGjaQZV4teB0R/q3W8sRIYhJBBgRAgAJBQJCyCFKAhsMAAoJEBwpvA0YF3Nk
7a8AniFFotw1x2X+oryu3Q3nNtmxoKHpAJ9HU7jw7ydg33dI9J8gVkrmsSZ2/w==
=nvqq
-----END PGP PRIVATE KEY BLOCK-----
'),
(4, 'rsa2048', '
-----BEGIN PGP PUBLIC KEY BLOCK-----
Version: GnuPG v1.4.1 (GNU/Linux)

mQELBELIJbEBCADAIdtcoLAmQfl8pb73pPRuEYx8qW9klLfCGG5A4OUOi00JHNwP
ZaABe1PGzjoeXrgM1MTQZhoZu1Vdg+KDI6XAtiy9P6bLg7ntsXksD4wBoIKtQKc2
55pdukxTiu+xeJJG2q8ZZPOp97CV9fbQ9vPCwgnuSsDCoQlibZikDVPAyVTvp7Jx
5rz8yXsl4sxvaeMZPqqFPtA/ENeQ3cpsyR1BQXSvoZpH1Fq0b8GcZTEdWWD/w6/K
MCRC8TmgEd+z3e8kIsCwFQ+TSHbCcxRWdgZE7gE31sJHHVkrZlXtLU8MPXWqslVz
R0cX+yC8j6bXI6/BqZ2SvRndJwuunRAr4um7AAYptB5SU0EgMjA0OCA8cnNhMjA0
OEBleGFtcGxlLm9yZz6JATQEEwECAB4FAkLIJbECGwMGCwkIBwMCAxUCAwMWAgEC
HgECF4AACgkQnc+OnJvTHyQqHwf8DtzuAGmObfe3ggtn14x2wnU1Nigebe1K5liR
nrLuVlLBpdO6CWmMUzfKRvyZlx54GlA9uUQSjW+RlgejdOTQqesDrcTEukYd4yzw
bLZyM5Gb3lsE/FEmE7Dxw/0Utf59uACqzG8LACQn9J6sEgZWKxAupuYTHXd12lDP
D3dnU4uzKPhMcjnSN00pzjusP7C9NZd3OLkAx2vw/dmb4Q+/QxeZhVYYsAUuR2hv
9bgGWopumlOkt8Zu5YG6+CtTbJXprPI7pJ1jHbeE+q/29hWJQtS8Abx82AcOkzhv
S3NZKoJ/1DrGgoDAu1mGkM4KvLAxfDs/qQ9dZhtEmDbKPLTVEA==
=lR4n
-----END PGP PUBLIC KEY BLOCK-----
', '
-----BEGIN PGP PRIVATE KEY BLOCK-----
Version: GnuPG v1.4.1 (GNU/Linux)

lQOWBELIJbEBCADAIdtcoLAmQfl8pb73pPRuEYx8qW9klLfCGG5A4OUOi00JHNwP
ZaABe1PGzjoeXrgM1MTQZhoZu1Vdg+KDI6XAtiy9P6bLg7ntsXksD4wBoIKtQKc2
55pdukxTiu+xeJJG2q8ZZPOp97CV9fbQ9vPCwgnuSsDCoQlibZikDVPAyVTvp7Jx
5rz8yXsl4sxvaeMZPqqFPtA/ENeQ3cpsyR1BQXSvoZpH1Fq0b8GcZTEdWWD/w6/K
MCRC8TmgEd+z3e8kIsCwFQ+TSHbCcxRWdgZE7gE31sJHHVkrZlXtLU8MPXWqslVz
R0cX+yC8j6bXI6/BqZ2SvRndJwuunRAr4um7AAYpAAf/QZsrrz0c7dgWwGqMIpw6
fP+/lLa74+fa2CFRWtYowEiKsfDg/wN7Ua07036dNhPa8aZPsU6SRzm5PybKOURe
D9pNt0FxJkX0j5pCWfjSJgTbc1rCdqZ/oyBk/U6pQtf//zfw3PbDl7I8TC6GOt2w
5NgcXdsWHP7LAmPctOVUyzFsenevR0MFTHkMbmKI1HpFm8XN/e1Fl+qIAD+OagTF
5B32VvpoJtkh5nxnIuToNJsa9Iy7F9MM2CeFOyTMihMcjXKBBUaAYoF115irBvqu
7N/qWmzqLg8yxBZ56mh6meCF3+67VA2y7fL8rhw2QuqgLg1JFlKAVL+9crCSrn//
GQQA1kT7FytW6BNOffblFYZkrJer3icoRDqa/ljgH/yVaWoVT1igy0E9XzYO7MwP
2usj/resLy0NC1qCthk51cZ/wthooMl88e5Wb4l5FYwBEac7muSBTo4W8cAH1hFj
TWL6XAGvEzGX3Mt9pn8uYGlQLZAhJoNCAU2EOCbN1PchDvsEAOWNKYesuUVk8+sQ
St0NDNhd9BWtTWTHkCZb1dKC3JTfr9PqkTBLrWFbYjkOtvdPAW7FDaXXXZfdH1jH
WfwP3Q+I6sqgSaWpCS4dBAns3/RVtO7czVgyIwma04iIvJqderYrfvkUq95KfwP2
V8wXkhrPPPxyrg5y3wQlpY2jb5RBBAC17SK1ms+DBtck4vpdjp3SJ32SbyC/DU30
89Q12j74S7Zdu1qZlKnvy3kWPYX/hMuSzGZ+mLVJNFEqH2X01aFzppYz0hdI9PGB
9tTFEqZWQL9ZkXfjc79Cgnt12pNukRbtw0N/kyutOdIFHVT79wVAd+powqziXJsC
Kc+4xjwSCkZitB5SU0EgMjA0OCA8cnNhMjA0OEBleGFtcGxlLm9yZz6JATQEEwEC
AB4FAkLIJbECGwMGCwkIBwMCAxUCAwMWAgECHgECF4AACgkQnc+OnJvTHyQqHwf8
DtzuAGmObfe3ggtn14x2wnU1Nigebe1K5liRnrLuVlLBpdO6CWmMUzfKRvyZlx54
GlA9uUQSjW+RlgejdOTQqesDrcTEukYd4yzwbLZyM5Gb3lsE/FEmE7Dxw/0Utf59
uACqzG8LACQn9J6sEgZWKxAupuYTHXd12lDPD3dnU4uzKPhMcjnSN00pzjusP7C9
NZd3OLkAx2vw/dmb4Q+/QxeZhVYYsAUuR2hv9bgGWopumlOkt8Zu5YG6+CtTbJXp
rPI7pJ1jHbeE+q/29hWJQtS8Abx82AcOkzhvS3NZKoJ/1DrGgoDAu1mGkM4KvLAx
fDs/qQ9dZhtEmDbKPLTVEA==
=WKAv
-----END PGP PRIVATE KEY BLOCK-----
'),
(6, 'rsaenc2048', '
-----BEGIN PGP PUBLIC KEY BLOCK-----
Version: GnuPG v1.4.1 (GNU/Linux)

mQELBELr2m0BCADOrnknlnXI0EzRExf/TgoHvK7Xx/E0keWqV3KrOyC3/tY2KOrj
UVxaAX5pkFX9wdQObGPIJm06u6D16CH6CildX/vxG7YgvvKzK8JGAbwrXAfk7OIW
czO2zRaZGDynoK3mAxHRBReyTKtNv8rDQhuZs6AOozJNARdbyUO/yqUnqNNygWuT
4htFDEuLPIJwAbMSD0BvFW6YQaPdxzaAZm3EWVNbwDzjgbBUdBiUUwRdZIFUhsjJ
dirFdy5+uuZru6y6CNC1OERkJ7P8EyoFiZckAIE5gshVZzNuyLOZjc5DhWBvLbX4
NZElAnfiv+4nA6y8wQLSIbmHA3nqJaBklj85AAYptCVSU0EgMjA0OCBFbmMgPHJz
YTIwNDhlbmNAZXhhbXBsZS5vcmc+iQE0BBMBAgAeBQJC69ptAhsDBgsJCAcDAgMV
AgMDFgIBAh4BAheAAAoJEMiZ6pNEGVVZHMkIAJtGHHZ9iM8Yq1rr0zl1L6SvlQP8
JCaxHa31wH3PKqGtq2M+cpb2rXf7gAY/doHJPXggfVzkyFrysmQ1gPbDGYLyOutw
+IkhihEb5bWxQBNj+3zAFs1YX6v2HXWbSUSmyY1V9/+NTtKk03olDc/swd3lXzku
UOhcgfpBgIt3Q+MpT6M2+OIF7lVfSb1rWdpwTfGhZzW9szQOeoS4gPvxCCRyuabQ
RJ6DWH61F8fFIDJg1z+A/Obx4fqX6GOA69RzgZ3oukFBIXxNwV9PZNnAmHtZVYO8
0g/oVYBbuvOYedffDBeQarhERZ5W2TnIE+nqY61YOLBqosliygdZTXULzNi5AQsE
QuvaugEIAOuCJZdkzORA6e1lr81Lnr4JzMsVBFA+X/yIkBbV6qX/A4nVSLAZKNPX
z1YIrMTu+1rMIiy10IWbA6zgMTpzPhJRfgePONgdnCYyK5Ksh5/C5ntzKwwGwxfK
lAXIxJurCHXTbEa+YvPdn76vJ3HsXOXVEL+fLb4U3l3Ng87YM202Lh1Ha2MeS2zE
FZcAoKbFqAAjDLEai64SoOFh0W3CsD1DL4zmfp+YZrUPHTtZadsi53i4KKW/ws9U
rHlolqYNhYze/uRLyfnUx9PN4r/GhEzauyDMV0smo91uB3aewPft+eCpmeWnu0PF
JVK4xyRmhIq2rVCw16a1pBJirvGM+y0ABimJAR8EGAECAAkFAkLr2roCGwwACgkQ
yJnqk0QZVVku1wgAg1bLSjPkhw+ldG5HzumpqR84+JKyozdJaJzefu2+1iqYE0B0
WLz2PJVIiK41xiEkKhBvTOQYuXmtWqAWXptD91P5SoXoNJWLQO3TNwarANhHxkWg
w/TOUxQqoctlRUej5NDD+4eW5G9lcS1FEGuKDWtX096u80vO+TbyJjvx2eVM1k+X
dmeYsGOiNgDimCreJGYc14G7eY9jt24gw10n1sMAKI1qm6lcoHqZ9OOyla+wJdro
PYZGO7R8+1O9R22WrK6BYDT5j/1JwMZqbOESjNvDEVT0yOHClCHRN4CChbt6LhKh
CLUNdz/udIt0JAC6c/HdPLSW3HnmM3+iNj+Kug==
=pwU2
-----END PGP PUBLIC KEY BLOCK-----
', '
-----BEGIN PGP PRIVATE KEY BLOCK-----
Version: GnuPG v1.4.1 (GNU/Linux)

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
=UKh3
-----END PGP PRIVATE KEY BLOCK-----
');

INSERT INTO pgp_pub_messages (id, data) VALUES
(1, '
-----BEGIN PGP MESSAGE-----
Version: GnuPG v1.4.1 (GNU/Linux)

hQEOA9k2z2S7c/RmEAQAgVWW0DeLrZ+1thWJGBPp2WRFL9HeNqqWHbKJCXJbz1Uy
faUY7yxVvG5Eutmo+JMiY3mg23/DgVVXHQZsTWpGvGM6djgUNGKUjZDbW6Nog7Mr
e78IywattCOmgUP9vIwwg3OVjuDCN/nVirGQFnXpJBc8DzWqDMWRWDy1M0ZsK7AD
/2JTosSFxUdpON0DKtIY3GLzmh6Nk3iV0g8VgJKUBT1rhCXuMDj3snm//EMm7hTY
PlnObq4mIhgz8NqprmhooxnU0Kapofb3P3wCHPpU14zxhXY8iKO/3JhBq2uFcx4X
uBMwkW4AdNxY/mzJZELteTL8Tr0s7PISk+owb4URpG3n0jsBc0CVULxrjh5Ejkdw
wCM195J6+KbQxOOFQ0b3uOVvv4dEgd/hRERCOq5EPaFhlHegyYJ7YO842vnSDA==
=PABx
-----END PGP MESSAGE-----
'),
(4, '
-----BEGIN PGP MESSAGE-----
Version: GnuPG v1.4.1 (GNU/Linux)

hQEMA/0CBsQJt0h1AQf+JyYnCiortj26P11zk28MKOGfWpWyAhuIgwbJXsdQ+e6r
pEyyqs9GC6gI7SNF6+J8B/gsMwvkAL4FHAQCvA4ZZ6eeXR1Of4YG22JQGmpWVWZg
DTyfhA2vkczuqfAD2tgUpMT6sdyGkQ/fnQ0lknlfHgC5GRx7aavOoAKtMqiZW5PR
yae/qR48mjX7Mb+mLvbagv9mHEgQSmHwFpaq2k456BbcZ23bvCmBnCvqV/90Ggfb
VP6gkSoFVsJ19RHsOhW1dk9ehbl51WB3zUOO5FZWwUTY9DJvKblRK/frF0+CXjE4
HfcZXHSpSjx4haGGTsMvEJ85qFjZpr0eTGOdY5cFhNJAAVP8MZfji7OhPRAoOOIK
eRGOCkao12pvPyFTFnPd5vqmyBbdNpK4Q0hS82ljugMJvM0p3vJZVzW402Kz6iBL
GQ==
=XHkF
-----END PGP MESSAGE-----
');

SELECT id, label, pgp_key_id(dearmor(armored)), pgp_sym_decrypt(dearmor(armored), pw, opts)
FROM pgp_messages WHERE id BETWEEN 2 AND 12 ORDER BY id;
SELECT id, label, encode(digest(pgp_sym_decrypt_bytea(dearmor(armored), pw), 'sha1'), 'hex')
FROM pgp_messages WHERE id IN (13, 14) ORDER BY id;
SELECT id, label, opts, encode(digest(pgp_sym_decrypt(dearmor(armored), pw, opts), 'sha1'), 'hex')
FROM pgp_messages WHERE id IN (15, 16) ORDER BY id;
SELECT id, (pgp_armor_headers(armored)).* FROM pgp_messages WHERE id IN (1, 15, 17) ORDER BY id, 2;

--@ error 39000
SELECT pgp_sym_decrypt(dearmor(armored), pw) FROM pgp_messages WHERE id = 1;

--@ error 39000
SELECT pgp_sym_decrypt(dearmor(armored), pw, opts) FROM pgp_messages WHERE id = 17;

--@ error 39000
SELECT pgp_sym_decrypt(dearmor(armored), 'not foobar') FROM pgp_messages WHERE id = 2;

--@ error 39000
SELECT pgp_sym_decrypt(substring(dearmor(armored) FROM 1 FOR 30), pw) FROM pgp_messages WHERE id = 2;

--@ error 39000
SELECT pgp_sym_decrypt(overlay(dearmor(armored) PLACING '\xffff' FROM 40), pw) FROM pgp_messages WHERE id = 2;

--@ error 39000
SELECT pgp_sym_decrypt('\x00', 'key');

-- Encrypting is random: only what decrypting gives back is shown.
SELECT o, pgp_sym_decrypt(pgp_sym_encrypt('Pässwörd 😀 ' || o, 'k3y', o), 'k3y') AS back,
       pgp_key_id(pgp_sym_encrypt('x', 'k', o))
FROM unnest(ARRAY['', 'cipher-algo=aes128', 'cipher-algo=aes192', 'cipher-algo=aes256', 'cipher-algo=3des',
                  'compress-algo=0', 'compress-algo=1', 'compress-algo=2', 'compress-algo=1, compress-level=9',
                  'compress-algo=2, compress-level=1', 'convert-crlf=1', 'disable-mdc=1', 'sess-key=1',
                  'sess-key=1, cipher-algo=aes256', 's2k-mode=0', 's2k-mode=1', 's2k-mode=3', 's2k-mode=3, s2k-count=1024',
                  's2k-mode=3, s2k-count=65011712', 's2k-digest-algo=md5', 's2k-digest-algo=sha1',
                  's2k-cipher-algo=aes256', 'unicode-mode=1', 'unicode-mode=0',
                  'cipher-algo=aes256, compress-algo=2, s2k-mode=1, s2k-digest-algo=md5, sess-key=1']) o
ORDER BY o;

SELECT id, pgp_sym_decrypt(pgp_sym_encrypt(t, 'pw' || id, 'compress-algo=1'), 'pw' || id) = t,
       pgp_sym_decrypt_bytea(pgp_sym_encrypt_bytea(by, 'pw', 'cipher-algo=aes192'), 'pw') = by
FROM ledger WHERE id % 40 = 0 OR id > 1001 ORDER BY id;
SELECT pgp_sym_decrypt(pgp_sym_encrypt(repeat('x', 65530), '1'), '1') = repeat('x', 65530),
       pgp_sym_decrypt(pgp_sym_encrypt('', 'k'), 'k') = '',
       pgp_sym_decrypt(pgp_sym_encrypt(E'a\r\nb\nc', 'k', 'convert-crlf=1'), 'k', 'convert-crlf=1'),
       pgp_sym_decrypt(pgp_sym_encrypt(E'a\r\nb\nc', 'k', 'convert-crlf=1'), 'k') = E'a\r\r\nb\r\nc',
       length(armor(pgp_sym_encrypt('x', 'k'))) > 0;

--@ error 39000
SELECT pgp_sym_encrypt('x', 'k', 'cipher-algo=bf');

--@ error 39000
SELECT pgp_sym_encrypt('x', 'k', 'cipher-algo=cast5');

--@ error 39000
SELECT pgp_sym_encrypt('x', 'k', 'cipher-algo=nope');

--@ error 39000
SELECT pgp_sym_encrypt('x', 'k', 'compress-algo=7');

--@ error 39000
SELECT pgp_sym_encrypt('x', 'k', 'compress-level=10');

--@ error 39000
SELECT pgp_sym_encrypt('x', 'k', 's2k-mode=2');

--@ error 39000
SELECT pgp_sym_encrypt('x', 'k', 's2k-count=10');

--@ error 39000
SELECT pgp_sym_encrypt('x', 'k', 'no-such-option=1');

--@ error 39000
SELECT pgp_sym_encrypt('x', 'k', 'cipher-algo');

--@ error 39000
SELECT pgp_sym_decrypt(pgp_sym_encrypt_bytea('\x00ff', 'key'), 'key');

--@ error 39000
SELECT pgp_sym_decrypt(pgp_sym_encrypt('text', 'key'), 'other');

-- PGP, public key: fixed keys and messages, and random round trips.
SELECT id, name, pgp_key_id(dearmor(pubkey)), pgp_key_id(dearmor(seckey)) FROM pgp_keys WHERE id <> 4 ORDER BY id;

-- A key that can only sign.
--@ error 39000
SELECT pgp_key_id(dearmor(pubkey)) FROM pgp_keys WHERE id = 4;
SELECT id, pgp_key_id(dearmor(data)) FROM pgp_pub_messages ORDER BY id;
SELECT k.id, m.id, pgp_pub_decrypt(dearmor(m.data), dearmor(k.seckey))
FROM pgp_keys k JOIN pgp_pub_messages m ON (k.id, m.id) IN ((1, 1), (6, 4)) ORDER BY k.id;
SELECT encode(pgp_pub_decrypt_bytea(dearmor(data), dearmor(seckey)), 'escape')
FROM pgp_keys, pgp_pub_messages WHERE pgp_keys.id = 6 AND pgp_pub_messages.id = 4;
SELECT k.id, o, pgp_pub_decrypt(pgp_pub_encrypt('to ' || k.name || ' ' || o, dearmor(k.pubkey), o), dearmor(k.seckey)),
       pgp_pub_decrypt_bytea(pgp_pub_encrypt_bytea('\xdeadbeef', dearmor(k.pubkey)), dearmor(k.seckey), '', ''),
       pgp_pub_decrypt(pgp_pub_encrypt('x', dearmor(k.pubkey)), dearmor(k.seckey), '', 'convert-crlf=0'),
       pgp_key_id(pgp_pub_encrypt('x', dearmor(k.pubkey), o)) = pgp_key_id(dearmor(k.pubkey))
FROM pgp_keys k, unnest(ARRAY['', 'cipher-algo=aes256', 'compress-algo=2', 'disable-mdc=1']) o
WHERE k.id IN (1, 6) ORDER BY k.id, o;

--@ error 39000
SELECT pgp_pub_decrypt(dearmor(m.data), dearmor(k.seckey)) FROM pgp_keys k, pgp_pub_messages m WHERE k.id = 6 AND m.id = 1;

--@ error 39000
SELECT pgp_pub_decrypt(dearmor(m.data), dearmor(k.seckey)) FROM pgp_keys k, pgp_pub_messages m WHERE k.id = 4 AND m.id = 1;

--@ error 39000
SELECT pgp_pub_encrypt('x', dearmor(seckey)) FROM pgp_keys WHERE id = 1;

--@ error 39000
SELECT pgp_pub_encrypt('x', dearmor(pubkey)) FROM pgp_keys WHERE id = 4;

--@ error 39000
SELECT pgp_pub_decrypt(dearmor(m.data), dearmor(k.pubkey)) FROM pgp_keys k, pgp_pub_messages m WHERE k.id = 1 AND m.id = 1;

--@ error 39000
SELECT pgp_key_id('\x0102030405');

SELECT fips_mode();

-- Parameters, and COPY of the computed hashes in and out.
--@ bind 'p@ss' '$2a$04$abcdefghijklmnopqrstuu' 'sha256'
SELECT crypt($1, $2), encode(digest($1, $3), 'hex'), encode(hmac($1, $1, $3), 'hex');

--@ binary
--@ bind '\x0001ff' 'key'
SELECT digest($1::bytea, 'sha1'), encrypt($1::bytea, $2::bytea, 'aes'), armor($1::bytea);

COPY (SELECT id, username, hash FROM logins WHERE id <= 6 ORDER BY id) TO STDOUT;
COPY (SELECT id, hash, digest(hash, 'md5') FROM logins WHERE id <= 6 ORDER BY id) TO STDOUT (FORMAT csv, HEADER);
COPY (SELECT id, digest(hash, 'sha1') FROM logins WHERE id <= 3 ORDER BY id) TO STDOUT (FORMAT binary);
CREATE TABLE logins_copy (LIKE logins);
COPY logins TO '@RUN@/logins.bin' (FORMAT binary);
COPY logins_copy FROM '@RUN@/logins.bin' (FORMAT binary);
(SELECT * FROM logins EXCEPT SELECT * FROM logins_copy) UNION ALL (SELECT * FROM logins_copy EXCEPT SELECT * FROM logins);
TRUNCATE logins_copy;
COPY logins TO '@RUN@/logins.csv' (FORMAT csv);
COPY logins_copy FROM '@RUN@/logins.csv' (FORMAT csv);
(SELECT * FROM logins EXCEPT SELECT * FROM logins_copy) UNION ALL (SELECT * FROM logins_copy EXCEPT SELECT * FROM logins);
SELECT count(*) FROM logins_copy WHERE crypt(pw, hash) = hash;

-- tablefunc: crosstab in each form.
CREATE TABLE sales (region text, quarter text, product text, amount int);
INSERT INTO sales
SELECT (ARRAY['north', 'south', 'east', 'west', 'ünï'])[1 + g % 5], 'Q' || (1 + g % 4), 'p' || g % 3, g * 7 % 100
FROM generate_series(1, 120) g;
INSERT INTO sales VALUES ('north', 'Q9', 'p0', NULL), (NULL, 'Q1', 'p0', 5);

SELECT * FROM crosstab('SELECT region, quarter, sum(amount)::text FROM sales WHERE region IS NOT NULL
                        GROUP BY 1, 2 ORDER BY 1, 2')
    AS ct(region text, q1 text, q2 text, q3 text, q4 text) ORDER BY region;

SELECT * FROM crosstab('SELECT region, quarter, sum(amount)::int FROM sales GROUP BY 1, 2 ORDER BY 1, 2',
                       'SELECT DISTINCT quarter FROM sales ORDER BY 1')
    AS ct(region text, q1 int, q2 int, q3 int, q4 int, q9 int) ORDER BY region NULLS FIRST;

SELECT * FROM crosstab('SELECT region, quarter, count(*)::text FROM sales WHERE region IS NOT NULL GROUP BY 1, 2 ORDER BY 1, 2', 3)
    AS ct(region text, a text, b text, c text) ORDER BY region;

SELECT * FROM crosstab2('SELECT region, product, sum(amount)::text FROM sales WHERE region IS NOT NULL GROUP BY 1, 2 ORDER BY 1, 2')
ORDER BY row_name;
SELECT * FROM crosstab3('SELECT region, product, sum(amount)::text FROM sales WHERE region IS NOT NULL GROUP BY 1, 2 ORDER BY 1, 2')
ORDER BY row_name;
SELECT * FROM crosstab4('SELECT region, quarter, max(amount)::text FROM sales WHERE region IS NOT NULL GROUP BY 1, 2 ORDER BY 1, 2')
ORDER BY row_name;

--@ binary
SELECT ct FROM crosstab3('SELECT region, product, sum(amount)::text FROM sales WHERE region IS NOT NULL GROUP BY 1, 2 ORDER BY 1, 2') ct
ORDER BY ct.row_name;

--@ error 42601
SELECT * FROM crosstab('SELECT region, quarter, sum(amount) FROM sales GROUP BY 1, 2 ORDER BY 1, 2');

--@ error 42804
SELECT * FROM crosstab('SELECT region, quarter, sum(amount)::text FROM sales GROUP BY 1, 2 ORDER BY 1, 2')
    AS ct(region int, q1 text);

--@ error 22023
SELECT * FROM crosstab('SELECT region, quarter FROM sales') AS ct(region text, q1 text);

--@ error 22023
SELECT * FROM crosstab('SELECT region, quarter, sum(amount)::int FROM sales GROUP BY 1, 2 ORDER BY 1, 2',
                       'SELECT DISTINCT quarter, 1 FROM sales') AS ct(region text, q1 int);

--@ error 42P01
SELECT * FROM crosstab('SELECT a, b, c FROM no_such_table') AS ct(a text, b text);

-- connectby: every signature, branches, ordering, serials, loops.
CREATE TABLE tree (id text PRIMARY KEY, parent text, pos int);
INSERT INTO tree SELECT 'n' || g, CASE WHEN g = 1 THEN NULL ELSE 'n' || g / 3 END, (g * 7) % 5 FROM generate_series(1, 40) g;

SELECT * FROM connectby('tree', 'id', 'parent', 'n1', 0) AS t(id text, parent text, level int) ORDER BY id;
SELECT * FROM connectby('tree', 'id', 'parent', 'n1', 2, '/') AS t(id text, parent text, level int, branch text) ORDER BY branch;
SELECT * FROM connectby('tree', 'id', 'parent', 'pos', 'n1', 0, '~') AS t(id text, parent text, level int, branch text, seq int);
SELECT * FROM connectby('tree', 'id', 'parent', 'pos', 'n4', 0) AS t(id text, parent text, level int, seq int);
SELECT * FROM connectby('tree', 'id', 'parent', 'n13', 0, '.') AS t(id text, parent text, level int, branch text);
SELECT * FROM connectby('tree', 'id', 'parent', 'no such', 0) AS t(id text, parent text, level int);

INSERT INTO tree VALUES ('loop1', 'loop2', 1), ('loop2', 'loop1', 2);

--@ error 42P19
SELECT * FROM connectby('tree', 'id', 'parent', 'loop1', 0, '~') AS t(id text, parent text, level int, branch text);

--@ error 42P19
SELECT * FROM connectby('tree', 'id', 'parent', 'loop1', 0) AS t(id text, parent text, level int);

--@ error 22P02
SELECT * FROM connectby('tree', 'id', 'parent', 'n1', 0) AS t(id int, parent text, level int);

--@ error 42804
SELECT * FROM connectby('tree', 'id', 'parent', 'n1', 0, '/') AS t(id text, parent text, level int);

--@ error 42P01
SELECT * FROM connectby('no_tree', 'id', 'parent', 'n1', 0) AS t(id text, parent text, level int);

-- intagg.
SELECT int_array_aggregate(i4 ORDER BY id) FROM ledger WHERE id < 12;
SELECT tn, int_array_aggregate(id) FILTER (WHERE id % 37 = 0) FROM ledger GROUP BY tn ORDER BY tn NULLS FIRST;
SELECT int_array_enum(ARRAY[5, 3, NULL, 1]), int_array_enum('{}'::int[]) IS NULL;
SELECT x, count(*) FROM (SELECT int_array_enum(int_array_aggregate(id % 4)) AS x FROM ledger) s GROUP BY x ORDER BY x;
SELECT int_array_aggregate(x) FROM (VALUES (NULL::int), (1), (NULL)) v(x);

-- tcn: a listener sees each change by primary key.
CREATE TABLE watched (a int, b text, c int, PRIMARY KEY (a, b));
CREATE TRIGGER watched_tcn AFTER INSERT OR UPDATE OR DELETE ON watched
    FOR EACH ROW EXECUTE FUNCTION triggered_change_notification('watch_chan');
CREATE TABLE watched_default (k text PRIMARY KEY, v int);
CREATE TRIGGER watched_default_tcn AFTER INSERT OR UPDATE OR DELETE ON watched_default
    FOR EACH ROW EXECUTE FUNCTION triggered_change_notification();
--@ session listener
LISTEN watch_chan;
LISTEN tcn;
--@ session main
INSERT INTO watched VALUES (1, 'one', 10), (2, 'it''s "two"', 20);
UPDATE watched SET c = c + 1 WHERE a = 2;
DELETE FROM watched WHERE a = 1;
INSERT INTO watched_default VALUES ('ünï', 1);
BEGIN;
INSERT INTO watched VALUES (3, 'rolled back', 0);
ROLLBACK;
--@ session listener
SELECT 1;
--@ session main

CREATE TABLE no_key (x int);
CREATE TRIGGER no_key_tcn AFTER INSERT ON no_key FOR EACH ROW EXECUTE FUNCTION triggered_change_notification();
--@ error 39P01
INSERT INTO no_key VALUES (1);

CREATE TRIGGER watched_bad BEFORE INSERT ON watched FOR EACH ROW EXECUTE FUNCTION triggered_change_notification();
--@ error 39P01
INSERT INTO watched VALUES (9, 'x', 9);
DROP TRIGGER watched_bad ON watched;

CREATE TRIGGER watched_stmt AFTER INSERT ON watched FOR EACH STATEMENT EXECUTE FUNCTION triggered_change_notification();
--@ error 39P01
INSERT INTO watched VALUES (9, 'x', 9);
DROP TRIGGER watched_stmt ON watched;

CREATE TRIGGER watched_args AFTER INSERT ON watched FOR EACH ROW EXECUTE FUNCTION triggered_change_notification('a', 'b');
--@ error 39P01
INSERT INTO watched VALUES (9, 'x', 9);
DROP TRIGGER watched_args ON watched;
--@ disconnect listener

-- autoinc, insert_username, moddatetime.
CREATE SEQUENCE ids START 100;
CREATE TABLE docs (id int, title text, author text, modified timestamp DEFAULT '2000-01-01', note text);
CREATE TRIGGER docs_id BEFORE INSERT OR UPDATE ON docs FOR EACH ROW EXECUTE FUNCTION autoinc(id, ids);
CREATE TRIGGER docs_author BEFORE INSERT OR UPDATE ON docs FOR EACH ROW EXECUTE FUNCTION insert_username(author);
CREATE TRIGGER docs_modified BEFORE UPDATE ON docs FOR EACH ROW EXECUTE FUNCTION moddatetime(modified);
INSERT INTO docs (title) SELECT 'doc ' || g FROM generate_series(1, 5) g;
INSERT INTO docs (id, title, author) VALUES (0, 'zero id', 'someone'), (7, 'given id', NULL);
SELECT id, title, author, modified FROM docs ORDER BY id;
UPDATE docs SET note = 'edited', id = 0 WHERE title IN ('doc 2', 'doc 4');
SELECT id, title, author, note, modified > '2020-01-01' AS touched FROM docs ORDER BY id;
SELECT last_value FROM ids;

CREATE TRIGGER docs_bad BEFORE INSERT ON docs FOR EACH ROW EXECUTE FUNCTION autoinc(title, ids);
--@ error 09000
INSERT INTO docs (title) VALUES ('bad');
DROP TRIGGER docs_bad ON docs;

CREATE TRIGGER docs_bad BEFORE INSERT ON docs FOR EACH ROW EXECUTE FUNCTION insert_username(nosuch);
--@ error 09000
INSERT INTO docs (title) VALUES ('bad');
DROP TRIGGER docs_bad ON docs;

CREATE TRIGGER docs_bad BEFORE UPDATE ON docs FOR EACH ROW EXECUTE FUNCTION moddatetime(title);
--@ error 09000
UPDATE docs SET note = 'x' WHERE id = 7;
DROP TRIGGER docs_bad ON docs;

CREATE TRIGGER docs_bad AFTER UPDATE ON docs FOR EACH ROW EXECUTE FUNCTION moddatetime(modified);
--@ error XX000
UPDATE docs SET note = 'x' WHERE id = 7;
DROP TRIGGER docs_bad ON docs;

-- The time moddatetime wrote must not reach the state compared at the end.
ALTER TABLE docs DISABLE TRIGGER docs_modified;
UPDATE docs SET modified = '2001-01-01' WHERE modified > '2020-01-01';
VACUUM docs;
SELECT id, title, author, modified FROM docs ORDER BY id;

-- refint: check_primary_key on the referencing side, check_foreign_key on
-- the referenced side, with cascade, restrict and setnull.
CREATE TABLE dept (id int PRIMARY KEY, name text);
CREATE TABLE emp (id int PRIMARY KEY, dept_id int, name text);
CREATE TABLE badge (id int PRIMARY KEY, dept_id int);
CREATE TABLE desk (id int PRIMARY KEY, dept_id int);
INSERT INTO dept SELECT g, 'dept ' || g FROM generate_series(1, 6) g;
INSERT INTO emp SELECT g, 1 + g % 6, 'emp ' || g FROM generate_series(1, 30) g;
INSERT INTO badge SELECT g, 1 + g % 4 FROM generate_series(1, 12) g;
INSERT INTO desk SELECT g, 1 + g % 5 FROM generate_series(1, 10) g;
CREATE TRIGGER emp_pk AFTER INSERT OR UPDATE ON emp FOR EACH ROW
    EXECUTE FUNCTION check_primary_key('dept_id', 'dept', 'id');
CREATE TRIGGER dept_fk_cascade AFTER DELETE OR UPDATE ON dept FOR EACH ROW
    EXECUTE FUNCTION check_foreign_key(3, 'cascade', 'id', 'emp', 'dept_id', 'badge', 'dept_id', 'desk', 'dept_id');

--@ error 09000
INSERT INTO emp VALUES (100, 99, 'nowhere');

INSERT INTO emp VALUES (100, 2, 'somewhere');
DELETE FROM dept WHERE id = 3;
SELECT (SELECT count(*) FROM emp WHERE dept_id = 3), (SELECT count(*) FROM badge WHERE dept_id = 3),
       (SELECT count(*) FROM desk WHERE dept_id = 3), (SELECT count(*) FROM emp);

DROP TRIGGER dept_fk_cascade ON dept;
CREATE TRIGGER dept_fk_restrict AFTER DELETE OR UPDATE ON dept FOR EACH ROW
    EXECUTE FUNCTION check_foreign_key(1, 'restrict', 'id', 'emp', 'dept_id');
--@ error 09000
DELETE FROM dept WHERE id = 4;
DELETE FROM dept WHERE id = 4 AND NOT EXISTS (SELECT FROM emp WHERE dept_id = 4);
INSERT INTO dept VALUES (7, 'empty');
DELETE FROM dept WHERE id = 7;

DROP TRIGGER dept_fk_restrict ON dept;
CREATE TRIGGER dept_fk_setnull AFTER DELETE OR UPDATE ON dept FOR EACH ROW
    EXECUTE FUNCTION check_foreign_key(2, 'setnull', 'id', 'badge', 'dept_id', 'desk', 'dept_id');
DELETE FROM dept WHERE id = 2;
SELECT id, dept_id FROM badge ORDER BY id;
SELECT id, dept_id FROM desk ORDER BY id;

DROP TRIGGER dept_fk_setnull ON dept;

-- Any action other than cascade and restrict sets null.
CREATE TRIGGER dept_fk_bad AFTER DELETE ON dept FOR EACH ROW EXECUTE FUNCTION check_foreign_key(1, 'sideways', 'id', 'emp', 'dept_id');
DELETE FROM dept WHERE id = 5;
DROP TRIGGER dept_fk_bad ON dept;

CREATE TRIGGER dept_fk_bad AFTER DELETE ON dept FOR EACH ROW EXECUTE FUNCTION check_foreign_key(1, 'cascade', 'id');
--@ error XX000
DELETE FROM dept WHERE id = 6;
DROP TRIGGER dept_fk_bad ON dept;

SELECT id, dept_id, name FROM emp WHERE id % 5 = 0 OR id = 100 ORDER BY id;

-- Change the indexed table in place; GIN, GiST and bloom answers follow.
CREATE INDEX ledger_gin_some ON ledger USING gin (i4, t, d, u);
UPDATE ledger SET i4 = -i4, t = upper(t), d = d + 1000, u = md5(id::text || 'x')::uuid, i2 = i2 / 2,
       ts = ts + interval '1 year', ip = ip + 1, num = -num
WHERE id % 10 = 1 AND id < 300;
TRUNCATE answers;
SET enable_seqscan = off;
INSERT INTO answers SELECT * FROM questions ORDER BY q, id;
SELECT id FROM ledger WHERE t = 'TEXT 013' ORDER BY id;
SELECT id, i4 FROM ledger ORDER BY i4 <-> 1000, id LIMIT 6;
SELECT id FROM ledger WHERE d > '2027-01-01' ORDER BY id LIMIT 10;
RESET enable_seqscan;
SET enable_indexscan = off;
SET enable_bitmapscan = off;
SELECT * FROM check_answers();
SELECT id FROM ledger WHERE t = 'TEXT 013' ORDER BY id;
RESET enable_indexscan;
RESET enable_bitmapscan;

-- Moving and dropping the extensions.
CREATE SCHEMA crypto;
ALTER EXTENSION pgcrypto SET SCHEMA crypto;
--@ error 42883
SELECT digest('x', 'md5');
SELECT encode(crypto.digest('x', 'md5'), 'hex'), crypto.crypt('pw', '$1$abcdefgh');
ALTER EXTENSION pgcrypto SET SCHEMA public;
CREATE SCHEMA tf;
ALTER EXTENSION tablefunc SET SCHEMA tf;
SELECT * FROM tf.crosstab2('SELECT region, product, sum(amount)::text FROM sales WHERE region = ''east'' GROUP BY 1, 2 ORDER BY 1, 2');
SELECT extname, extnamespace::regnamespace FROM pg_extension ORDER BY 1;

--@ error 2BP01
DROP EXTENSION btree_gist;

--@ error 2BP01
DROP EXTENSION bloom RESTRICT;

--@ error 2BP01
DROP EXTENSION btree_gin;

--@ error 2BP01
DROP EXTENSION autoinc;

--@ error 2BP01
DROP EXTENSION tcn;

DROP EXTENSION bloom CASCADE;
DROP EXTENSION btree_gin CASCADE;
DROP EXTENSION refint CASCADE;
DROP EXTENSION tablefunc;
DROP EXTENSION intagg;
SELECT relname FROM pg_class WHERE relname LIKE 'ledger_%' AND relkind = 'i' ORDER BY 1;
SELECT tgname FROM pg_trigger WHERE NOT tgisinternal ORDER BY 1;
SELECT extname, kind, count(*) FROM ext_members GROUP BY 1, 2 ORDER BY 1, 2;

SELECT count(*), count(DISTINCT i4), sum(i2), count(DISTINCT t) FROM ledger;

-- GiST pages depend on how the index was built and grew, and index sizes are
-- compared after the test: rebuild every GiST index last.
REINDEX INDEX ledger_gist_num;
REINDEX INDEX ledger_gist_text;
REINDEX INDEX ledger_gist_time;
REINDEX INDEX ledger_gist_misc;
REINDEX TABLE booking;
