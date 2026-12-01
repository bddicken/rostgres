-- Values of many types living in tables: loaded, read back in text and
-- binary, passed in as parameters, copied out and in again, cast, compared,
-- sorted, grouped, indexed, changed in place, and fed bad input.
--
-- Weighted towards the types whose C files are already ported: inet/cidr,
-- macaddr/macaddr8, bit/varbit, json/jsonpath/jsonb operators, range
-- support, row types, uuid, bytea, money, varchar/char/name, enum,
-- tsvector/tsquery, pg_lsn, LIKE, and the ICU and builtin locale code.

CREATE TYPE mood AS ENUM ('sad', 'ok', 'happy', 'ecstatic');
CREATE TYPE pair AS (k text, v int);
CREATE COLLATION ci (provider = icu, locale = 'und-u-ks-level2', deterministic = false);

CREATE TABLE vals (
    id     int PRIMARY KEY,
    addr   inet,
    net    cidr,
    mac    macaddr,
    mac8   macaddr8,
    bits   bit(8),
    vbits  varbit(16),
    doc    json,
    docb   jsonb,
    path   jsonpath,
    span   int4range,
    spans  int4multirange,
    nspan  numrange,
    pr     pair,
    prs    pair[],
    uid    uuid,
    amount numeric,
    cash   money,
    label  text,
    code   varchar(10),
    flag   char(3),
    nm     name,
    blob   bytea,
    day    date,
    at     timestamp,
    atz    timestamptz,
    dur    interval,
    mood   mood,
    tags   text[],
    tsv    tsvector,
    tq     tsquery,
    lsn    pg_lsn,
    ok     bool
);

-- Three hundred computed rows.
INSERT INTO vals
SELECT g,
       a,
       network(a),
       lpad(to_hex(g * 9973 + 1), 12, '0')::macaddr,
       lpad(to_hex(g::bigint * 131071 * 65537), 16, '0')::macaddr8,
       g::bit(8),
       substring(((g::bigint * 2654435761) % 65536)::bit(16) FROM 1 FOR 1 + g % 16),
       d,
       d::jsonb,
       (CASE g % 4 WHEN 0 THEN '$.tags[*]'
                   WHEN 1 THEN '$.meta.level'
                   WHEN 2 THEN '$.price ? (@ > 100)'
                   ELSE 'strict $.meta.note' END)::jsonpath,
       int4range(g, g + g % 10),
       int4multirange(int4range(g, g + 3), int4range(g + 5, g + 5 + g % 4)),
       numrange(round(g / 3.0, 3), round(g / 2.0, 3), CASE WHEN g % 2 = 0 THEN '[)' ELSE '(]' END),
       row(CASE WHEN g % 50 = 0 THEN 'a,b "q" (x)\' ELSE 'k' || g % 17 END,
           CASE WHEN g % 13 = 0 THEN NULL ELSE g END)::pair,
       CASE WHEN g % 9 = 0 THEN '{}'::pair[]
            ELSE ARRAY[row('p' || g % 5, g % 7)::pair, row(NULL, g)::pair] END,
       md5(g::text)::uuid,
       round(g * 1234.5678 / 7, 4) * (CASE WHEN g % 4 = 0 THEN -1 ELSE 1 END),
       (g * 3.33)::numeric::money,
       l,
       'C' || lpad(g::text, 4, '0'),
       chr(65 + g % 26) || 'x',
       'n_' || g,
       CASE WHEN g % 10 = 0 THEN '\x00'::bytea ELSE decode(substr(md5(g::text), 1, 2 * (1 + g % 8)), 'hex') END,
       date '2024-01-01' + g,
       timestamp '2024-01-01 00:00' + g * interval '1 hour 7 minutes',
       timestamptz '2024-06-30 12:00+00' - g * interval '3 days 5 minutes',
       g * interval '1 day 3 seconds',
       (enum_range(NULL::mood))[1 + g % 4],
       ARRAY['t' || g % 5, 't' || g % 7],
       ('w' || g % 10 || ':1 w' || g % 13 || ':2A shared:3')::tsvector,
       ('w' || g % 10 || ' & !w' || (g + 1) % 13)::tsquery,
       (to_hex(g) || '/' || to_hex(g * 65537))::pg_lsn,
       CASE WHEN g % 11 = 0 THEN NULL ELSE g % 3 = 0 END
FROM generate_series(1, 300) g,
     LATERAL (SELECT CASE g % 3
                 WHEN 0 THEN ('10.' || g % 256 || '.' || (g * 7) % 256 || '.' || (g * 13) % 256 || '/' || 8 + g % 25)::inet
                 WHEN 1 THEN ('192.168.' || g % 4 || '.' || g % 256)::inet
                 ELSE ('2001:db8::' || to_hex(g * 37) || '/' || 64 + g % 65)::inet END AS a,
                 CASE g % 6
                 WHEN 0 THEN 'Item ' || g
                 WHEN 1 THEN 'item_' || g
                 WHEN 2 THEN 'Ünïcödé ' || g
                 WHEN 3 THEN 'école ' || g
                 WHEN 4 THEN '日本語テキスト' || g
                 ELSE 'ITEM%' || g END AS l) s1,
     LATERAL (SELECT CASE WHEN g % 20 = 0
                 THEN ('{ "id" : ' || g || ', "dup": 1, "dup": 2 }')::json
                 ELSE json_build_object('id', g, 'name', l,
                          'tags', to_json(ARRAY['t' || g % 5, 't' || g % 7]),
                          'price', round(g * 1.25, 2),
                          'meta', json_build_object('level', g % 4, 'even', g % 2 = 0,
                                                    'note', CASE WHEN g % 7 = 0 THEN NULL ELSE 'n' || g END)) END AS d) s2;

-- Boundary rows: all nulls, empty values, extremes, multibyte text.
INSERT INTO vals (id) VALUES (1001);

INSERT INTO vals VALUES
(1002, '0.0.0.0/0', '0.0.0.0/0', '00:00:00:00:00:00', '00:00:00:00:00:00:00:00', B'00000000', B'',
 '{}', '[]', '$', 'empty', '{}', 'empty', '(,)', '{}', '00000000-0000-0000-0000-000000000000',
 0, 0, '', '', '', '', '', '-infinity', '-infinity', '-infinity', '-infinity', 'sad', '{}',
 '', '', '0/0', false),
(1003, '255.255.255.255/32', 'ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff/128', 'ff:ff:ff:ff:ff:ff',
 'ff:ff:ff:ff:fe:ff:ff:ff', B'11111111', B'1111111111111111',
 '{"deep": {"a": [1, [2, [3, [4, [5]]]]], "big": 1e308, "neg": -0.000000000000000001, "s": "é\t\"q\""}}',
 '{"deep": {"a": [1, [2, [3, [4, [5]]]]], "big": 1e308, "neg": -0.000000000000000001, "s": "é\t\"q\""}}',
 'lax $.deep.a[last].** ? (@.type() == "number" && @ >= 3)',
 '(,)', '{(,)}', '(-infinity,infinity)', '("x\"y",2147483647)',
 '{"(\"\",-2147483648)","(NULL,0)",NULL}', 'ffffffff-ffff-ffff-ffff-ffffffffffff',
 'NaN', '92233720368547758.07', repeat('Lorem ipsum ', 400), 'ZZZZZZZZZZ', 'zzz',
 repeat('n', 70), decode(repeat(md5('x'), 100), 'hex'), 'infinity', 'infinity', 'infinity',
 'infinity', 'ecstatic', '{NULL,"","a b","q\"t",ünï}', 'zebra:16383C ''long phrase'':1',
 '(a | b) <-> !c & d:*AB', 'FFFFFFFF/FFFFFFFF', true),
(1004, '::', '::/0', '08-00-2b-01-02-03', '0800.2b01.0203.0405', B'01010101', B'0',
 '{"emoji": "😀", "greek": "Ωμέγα", "esc": "☺"}', '{"emoji": "😀", "greek": "Ωμέγα", "esc": "☺"}',
 '$.emoji like_regex "^.$"', '[-2147483648,-2147483647)', '{[1,2),[3,4),[5,6)}', '[-1.5,1.5]',
 '(Ωμέγα,-1)', '{"(Ωμέγα,1)"}', 'A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11', '-1e-20', '-0.01',
 '😀 emoji Ωμέγα Straße ǅ', 'Straße', 'ß', 'Ωμέγα', '\xdeadbeef', '2000-02-29', '1999-12-31 23:59:59.999999',
 '2000-01-01 00:00:00+14', '-178000000 years', 'happy', '{😀,Ωμέγα}', 'ωμέγα:1 straße:2', 'ωμέγα', '1/1', NULL),
(1005, '1.2.3.4', '1.2.3', 'ab:cd:ef:01:23:45', 'ab:cd:ef:ff:fe:01:23:45', B'10000000', B'1',
 '[1, "two", null, true, {"x": []}]', '[1, "two", null, true, {"x": []}]', '$[*] ? (@ == null)',
 '[0,1)', '{[0,1),[1,2)}', '[0,0]', '(" ",)', '{"(\" \",)"}', '{a0eebc99-9c0b4ef8-bb6d6bb9-bd380a12}',
 '1e1000', '-92233720368547758.08', 'tab	and
newline', 'a''b', 'q', 'quote"me', '\x7f80', '4713-01-01 BC', '294276-12-31 23:59:59',
 '1970-01-01 00:00:00+00', '1 year 2 mons 3 days 04:05:06.789', 'ok', '{{1,2},{3,4}}',
 'a:1,2,3 b:2B', '!a', 'A/B', false);

-- Text format, everything.
SELECT * FROM vals ORDER BY id;

-- Binary format: every type's send function.
--@ binary
SELECT * FROM vals ORDER BY id;

--@ binary
SELECT id, pr, prs, (pr).k, tags[1], docb -> 'meta', span * '[0,50)'::int4range FROM vals WHERE id % 37 = 0 OR id > 1000 ORDER BY id;

-- Network types.
SELECT id, addr, net, host(addr), masklen(addr), family(addr), broadcast(addr), netmask(addr),
       hostmask(addr), abbrev(addr), abbrev(net), text(addr)
FROM vals WHERE id % 23 = 0 OR id > 1000 ORDER BY id;

SELECT id, addr, addr << '10.0.0.0/8', addr <<= '192.168.0.0/16', net >> addr, addr && '2001:db8::/32',
       inet_same_family(addr, '1.1.1.1'), set_masklen(addr, 16),
       CASE WHEN family(addr) = 4 THEN addr & '255.255.0.0' END, ~addr
FROM vals WHERE id BETWEEN 1 AND 12 OR id > 1000 ORDER BY id;

SELECT addr + 300, addr - 1, inet_merge(addr, '10.255.0.1') FROM vals WHERE id IN (3, 6, 9, 1005) ORDER BY id;

SELECT inet '192.168.1.5' - inet '192.168.0.1', inet '::ffff:1.2.3.4' | inet '::0.0.255.255',
       cidr '10.0.0.0/8' = inet '10.0.0.0/8', inet '10.1.2.3/8'::cidr, cidr '192.168/16',
       '10.1.2.3/24'::inet::text, '::ffff:10.1.2.3'::inet;

--@ error 22003
SELECT inet '255.255.255.255' + 1;

--@ error 22P02
SELECT '10.1.2.3/8'::cidr;

--@ error 22P02
SELECT 'not.an.ip'::inet;

--@ error 22P02
INSERT INTO vals (id, addr) VALUES (5000, '10.1.2.3/33');

--@ error 22023
SELECT set_masklen(inet '10.0.0.1', 40);

--@ error 22023
SELECT inet '10.0.0.1' - inet '::1';

--@ error 22023
SELECT addr & '255.255.0.0' FROM vals WHERE id = 2;

SELECT family(addr), count(*), min(addr), max(addr), min(net), max(net)
FROM vals GROUP BY family(addr) ORDER BY 1 NULLS FIRST;

SELECT DISTINCT ON (net) net, addr, id FROM vals WHERE family(addr) = 4 ORDER BY net, addr, id LIMIT 15;

SELECT id, mac, mac8, trunc(mac), trunc(mac8), macaddr8_set7bit(mac8), mac::macaddr8, mac & 'ff:ff:ff:00:00:00', ~mac
FROM vals WHERE id % 41 = 0 OR id > 1000 ORDER BY id;

SELECT id, mac8::macaddr FROM vals WHERE id IN (1003, 1005) ORDER BY id;

--@ error 22003
SELECT mac8::macaddr FROM vals WHERE id = 1004;

--@ error 22P02
SELECT '01:02:03:04:05'::macaddr;

--@ error 22P02
SELECT '01:02:03:04:05:06:07:08:09'::macaddr8;

-- Bit strings.
SELECT id, bits, vbits, length(vbits), bit_count(bits), bits & B'11110000', bits | B'00000011',
       bits # B'01010101', ~bits, bits << 3, bits >> 2, vbits || B'101', get_bit(bits, 7),
       position(B'1' IN vbits), substring(bits FROM 3 FOR 4), bits::int, overlay(bits PLACING B'11' FROM 2)
FROM vals WHERE id % 29 = 0 OR id > 1000 ORDER BY id;

SELECT bit_and(bits), bit_or(bits), bit_xor(bits), count(DISTINCT vbits), count(DISTINCT bits) FROM vals;

SELECT vbits, count(*) FROM vals WHERE length(vbits) <= 3 GROUP BY vbits ORDER BY vbits NULLS FIRST;

SELECT B'1010'::bit(8), B'10101010'::bit(4), 255::bit(8)::int, (-1)::bit(12), B'101'::varbit(2), X'1F'::bit(8);

--@ error 22026
INSERT INTO vals (id, bits) VALUES (5000, B'101');

--@ error 22001
UPDATE vals SET vbits = B'11111111111111111' WHERE id = 1;

--@ error 22P02
SELECT B'1012';

--@ error 22P02
SELECT 'x1G'::varbit;

--@ error 22026
SELECT B'101' & B'11';

--@ error 2202E
SELECT set_bit(B'101', 5, 1);

-- json, jsonb and jsonpath.
SELECT id, doc, doc -> 'meta', doc ->> 'name', doc #> '{tags,1}', json_typeof(doc -> 'price')
FROM vals WHERE id % 19 = 0 OR id > 1000 ORDER BY id;

SELECT id, docb, docb @> '{"meta": {"level": 2}}', docb ? 'dup', docb ?| ARRAY['emoji', 'deep'],
       docb ?& ARRAY['id', 'meta'], docb - 'tags',
       CASE WHEN jsonb_typeof(docb) = 'object' THEN docb #- '{meta,note}' END, docb || '{"extra": [true]}'
FROM vals WHERE id % 20 IN (0, 1) AND id < 100 OR id > 1000 ORDER BY id;

SELECT id, path, jsonb_path_query_array(docb, path, '{}', true), docb @? path, jsonb_path_exists(docb, path, silent => true)
FROM vals WHERE id <= 12 OR id > 1000 ORDER BY id;

SELECT id, jsonb_path_query(docb, '$.meta ? (@.level >= $min && @.even == true)', '{"min": 2}')
FROM vals WHERE id <= 30 ORDER BY id;

SELECT jsonb_path_query_first(docb, '$.deep.a[1][1][1]'), jsonb_path_query(docb, '$.deep.*.size()'),
       docb @@ '$.deep.big > 1e300', jsonb_pretty(docb -> 'deep')
FROM vals WHERE id = 1003;

SELECT p, p::text FROM (VALUES ('$'::jsonpath), ('strict $.a[1 to last - 1]'), ('$."key with \"quote\""'),
       ('$ ? (@ starts with "ab")'), ('$.a.datetime("HH24:MI")'), ('-$.x * 2 + 1.5e3'),
       ('$.** ? (exists (@.x))'), ('$.keyvalue()[*].key'), ('$ ? (@ like_regex "^a.c$" flag "is")')) v(p)
ORDER BY 2;

SELECT json_agg(id ORDER BY id), json_object_agg(id, label ORDER BY id), jsonb_agg(docb -> 'id' ORDER BY id)
FROM vals WHERE id % 50 = 0;

SELECT row_to_json(v), to_json(v.prs), to_jsonb(v.span), json_build_array(v.addr, v.mac, v.bits, v.uid, v.cash, v.mood)
FROM vals v WHERE id IN (1, 1002, 1005) ORDER BY id;

SELECT doc::text = docb::text, docb::text, (docb -> 'price')::numeric, (docb -> 'meta' -> 'even')::bool,
       (docb -> 'id')::int
FROM vals WHERE id IN (2, 20, 40) ORDER BY id;

--@ error 22023
SELECT (docb -> 'name')::int FROM vals WHERE id = 2;

--@ error 22P02
SELECT '{"a": }'::json;

--@ error 22P02
SELECT '[1, 2'::jsonb;

--@ error 22P05
SELECT '{"z": "\u0000"}'::jsonb;

--@ error 42601
SELECT '$.a ? (@ ==)'::jsonpath;

--@ error 42601
SELECT 'last'::jsonpath;

--@ error 2201B
SELECT '$ ? (@ like_regex "(" )'::jsonpath;

--@ error 0A000
SELECT '$ ? (@ like_regex "a" flag "x")'::jsonpath;

--@ error 42883
SELECT id FROM vals ORDER BY doc LIMIT 1;

--@ error 42883
SELECT DISTINCT doc FROM vals;

-- jsonb subscripting, read and write.
SELECT docb['meta']['level'], docb['tags'][0], docb['deep']['a'][-1] FROM vals WHERE id IN (1, 1003) ORDER BY id;

-- Ranges and multiranges.
SELECT id, span, spans, nspan, lower(span), upper(span), isempty(span), lower_inc(nspan), upper_inf(span),
       span @> 10, spans @> 10, span && '[5,8)', span -|- '[0,1)', span << '[100,200)', span + int4range(upper(span), upper(span) + 1),
       spans * '{[0,20)}', spans - multirange(span)
FROM vals WHERE id <= 15 OR id > 1000 ORDER BY id;

SELECT range_agg(span), range_intersect_agg(spans), range_agg(spans) FROM vals WHERE id BETWEEN 40 AND 60;

SELECT range_merge(span, '[500,501)'), range_merge(spans), multirange(span), unnest(spans) FROM vals WHERE id IN (5, 7) ORDER BY id;

SELECT span, count(*), min(id) FROM vals WHERE id < 60 GROUP BY span ORDER BY span NULLS FIRST LIMIT 12;

SELECT int4range(1, 10, '[]'), int4range(NULL, 5), numrange(1.5, 1.5), '[3,7)'::int4range::text, '{}'::int4multirange,
       '{[1,3), [2,5), (7,9]}'::int4multirange, '[-infinity,infinity]'::numrange;

--@ error 22000
SELECT int4range(5, 1);

--@ error 22P02
SELECT '[1,2'::int4range;

--@ error 22P02
SELECT '{[1,2), (3'::int4multirange;

--@ error 22003
SELECT int4range(1, 2147483647, '[]');

--@ error 22000
SELECT '[1,5)'::int4range - '[2,3)';

-- Row types and arrays of them.
SELECT id, pr, (pr).k, (pr).v, prs, prs[1], (prs[1]).k, cardinality(prs), pr::text, prs::text
FROM vals WHERE id % 25 = 0 OR id > 1000 ORDER BY id;

SELECT pr, count(*) FROM vals GROUP BY pr ORDER BY pr NULLS FIRST LIMIT 20;

SELECT x.id, u.k, u.v, u.ord FROM vals x, LATERAL unnest(x.prs) WITH ORDINALITY u(k, v, ord)
WHERE x.id IN (1, 2, 1003, 1004) ORDER BY x.id, u.ord;

SELECT row('a', 1)::pair < row('a', 2)::pair, row('b', NULL)::pair = row('b', NULL)::pair,
       row('b', NULL)::pair IS NOT DISTINCT FROM row('b', NULL)::pair, row('a', 1)::pair *= row('a', 1)::pair,
       '("with ""quotes""",3)'::pair, '(  spaced  ,  4  )'::pair, '(,)'::pair IS NULL;

--@ error 22P02
SELECT '(a,1,extra)'::pair;

--@ error 22P02
SELECT '(a,notanint)'::pair;

--@ error 22P02
SELECT 'a,1'::pair;

--@ error 22P02
SELECT '{"(a,1)", (b,2'::pair[];

-- uuid, numeric, money.
SELECT id, uid, uid::text, uuid_extract_version(uid), amount, cash, cash::numeric, cash / 4, cash * 0.5, cash / 3
FROM vals WHERE id % 31 = 0 OR id > 1000 ORDER BY id;

SELECT uid, id FROM vals ORDER BY uid NULLS FIRST, id LIMIT 12;

SELECT sum(cash), min(cash), max(cash), avg(amount) FILTER (WHERE amount <> 'NaN'), min(amount), max(amount)
FROM vals;

SELECT cash_words(cash), cash::text FROM vals WHERE id IN (1, 299, 1004) ORDER BY id;

--@ error 22P02
SELECT 'xyz-not-a-uuid'::uuid;

--@ error 22P02
SELECT 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a1'::uuid;

--@ error 22P02
SELECT '$1.2.3'::money;

--@ error 22003
SELECT '92233720368547758.07'::money + '0.01'::money;

--@ error 0A000
SELECT 'NaN'::numeric::int;

-- Text: LIKE, ILIKE, regular expressions, collations.
SELECT id, label FROM vals WHERE label LIKE 'Item %' ORDER BY id LIMIT 8;

SELECT id, label FROM vals WHERE label ILIKE 'item%3' ORDER BY id;

SELECT id, label FROM vals WHERE label LIKE 'ITEM!%2_' ESCAPE '!' ORDER BY id;

SELECT id, label FROM vals WHERE label ILIKE 'ÜNÏ%9' OR label LIKE '%テキ%7' ORDER BY id;

SELECT id, label FROM vals WHERE label ~ '^[ée]cole 1\d$' OR label ~* '^ITEM_2\d$' ORDER BY id;

SELECT id, label FROM vals WHERE label SIMILAR TO '(Item|ITEM\%)1[05]%' ORDER BY id;

SELECT id, label FROM vals WHERE label COLLATE ci LIKE 'ÉCOLE 2%' ORDER BY id;

SELECT id, label FROM vals WHERE label COLLATE ci = 'ITEM 6' ORDER BY id;

SELECT left(label, 12) AS l, id FROM vals WHERE id <= 12 OR id > 1001 ORDER BY label COLLATE "C", id;

SELECT left(label, 12) AS l, id FROM vals WHERE id <= 12 OR id > 1001 ORDER BY label COLLATE "und-x-icu", id;

SELECT left(label, 12) AS l, id FROM vals WHERE id <= 12 OR id > 1001 ORDER BY label COLLATE "pg_c_utf8" DESC, id;

SELECT id, upper(nm COLLATE "pg_unicode_fast"), lower(label COLLATE "und-x-icu"), upper(code COLLATE "C"),
       initcap(label COLLATE "pg_c_utf8"), casefold(flag::text COLLATE "pg_unicode_fast")
FROM vals WHERE id IN (2, 3, 1004) ORDER BY id;

SELECT 'a' < 'B' COLLATE "C", 'a' < 'B' COLLATE "und-x-icu", 'ß' = 'SS' COLLATE ci, 'é' = 'E' COLLATE ci;

SELECT id, code, flag, nm, length(flag), octet_length(flag), flag || '|', code::char(2), nm::text, length(nm)
FROM vals WHERE id % 47 = 0 OR id > 1000 ORDER BY id;

SELECT quote_ident(label), quote_literal(label), quote_nullable(nm), ascii(label), lpad(label, 6, '*'),
       rtrim(flag), translate(label, 'tme', 'TME'), repeat(code, 2), md5(label), to_ascii('Kraków', 'LATIN2')
FROM vals WHERE id IN (1, 4, 1002, 1005) ORDER BY id;

--@ error 22001
INSERT INTO vals (id, code) VALUES (5000, 'ELEVEN CHAR');

--@ error 22001
UPDATE vals SET flag = 'abcd' WHERE id = 1;

--@ error 42704
SELECT label COLLATE "no-such-collation" FROM vals;

--@ error 0A000
SELECT label COLLATE ci ~ 'x' FROM vals WHERE id = 1;

--@ error 22025
SELECT 'abc' LIKE 'a\' ;

-- bytea.
SELECT id, blob, length(blob), encode(blob, 'base64'), encode(blob, 'escape'), encode(blob, 'hex'),
       CASE WHEN length(blob) > 0 THEN get_byte(blob, 0) END, blob || '\x2a', sha256(blob), substring(blob FROM 2 FOR 2)
FROM vals WHERE id % 43 = 0 OR id IN (1002, 1004, 1005) ORDER BY id;

SELECT blob, count(*) FROM vals WHERE length(blob) <= 2 GROUP BY blob ORDER BY blob LIMIT 10;

SELECT decode('3q2+7w==', 'base64'), decode('a\000b', 'escape'), convert_from('\xc3a9', 'UTF8'),
       'abc'::bytea, '\x'::bytea = ''::bytea, '\001\377'::bytea;

--@ error 22023
SELECT '\xZZ'::bytea;

--@ error 22023
SELECT '\x123'::bytea;

--@ error 22023
SELECT decode('###', 'base64');

--@ error 2202E
SELECT get_byte('\x01'::bytea, 5);

-- Dates and times, literal values only.
SELECT id, day, at, atz, dur, day + 1, at - interval '1 day', dur / 2, isfinite(day), extract(year FROM at)
FROM vals WHERE id % 53 = 0 OR id > 1000 ORDER BY id;

SELECT day, id FROM vals ORDER BY day NULLS FIRST, id LIMIT 6;

SELECT max(dur), min(dur), max(atz), min(at) FROM vals;

--@ error 22008
SELECT '2024-02-30'::date;

--@ error 22007
SELECT '1 fortnight'::interval;

--@ error 22007
SELECT 'not a time'::timestamp;

-- Enums.
SELECT mood, count(*), min(id), max(id) FROM vals GROUP BY mood ORDER BY mood NULLS FIRST;

SELECT enum_first(NULL::mood), enum_last(NULL::mood), enum_range('ok'::mood, 'ecstatic'::mood),
       'happy'::mood > 'ok', mood::text FROM vals WHERE id = 3;

--@ error 22P02
SELECT 'meh'::mood;

BEGIN;
ALTER TYPE mood ADD VALUE 'meh' AFTER 'sad';
--@ error 55P04
SELECT 'meh'::mood;
ROLLBACK;

ALTER TYPE mood ADD VALUE 'meh' AFTER 'sad';
UPDATE vals SET mood = 'meh' WHERE id % 8 = 1 AND mood = 'ok';
SELECT mood, count(*) FROM vals GROUP BY mood ORDER BY mood NULLS FIRST;
SELECT enumlabel, enumsortorder FROM pg_enum WHERE enumtypid = 'mood'::regtype ORDER BY enumsortorder;

-- Arrays.
SELECT id, tags, array_length(tags, 1), tags[2], tags[1:1], CASE WHEN array_ndims(tags) = 1 THEN tags || 'extra'::text END, 't1' = ANY (tags), tags @> '{t3}',
       array_to_string(tags, ',', '∅'), tags::text
FROM vals WHERE id % 37 = 0 OR id > 1000 ORDER BY id;

SELECT array_agg(DISTINCT tags[1] ORDER BY tags[1]), array_agg(mood ORDER BY id) FILTER (WHERE id < 10) FROM vals;

SELECT tags, count(*) FROM vals GROUP BY tags ORDER BY tags NULLS FIRST LIMIT 10;

--@ error 22P02
SELECT '{1,2'::int[];

--@ error 22P02
SELECT '{{1,2},{3}}'::int[];

-- Text search values.
SELECT id, tsv, tq, tsv @@ tq, length(tsv), strip(tsv), setweight(tsv, 'B'), tsvector_to_array(tsv),
       numnode(tq), querytree(tq), ts_rank(tsv, tq), ts_rank_cd(tsv, 'shared'::tsquery)
FROM vals WHERE id % 33 = 0 OR id > 1001 ORDER BY id;

SELECT tsv || 'extra:4', ts_delete(tsv, 'shared'), ts_filter(setweight(tsv, 'A', '{shared}'), '{a}'),
       tq && 'x', tq || 'y', !! tq, tq @> 'w1'::tsquery, ts_rewrite(tq, 'w1', 'w11 | w12')
FROM vals WHERE id IN (1, 2, 1003) ORDER BY id;

SELECT (unnest(tsv)).lexeme, count(*) FROM vals GROUP BY 1 ORDER BY 1;

--@ error 42601
SELECT 'a:0'::tsvector;

--@ error 42601
SELECT 'fat & '::tsquery;

--@ error 42601
SELECT 'a <-> (b'::tsquery;

-- pg_lsn, bool and small integers.
SELECT id, lsn, lsn - '0/0', CASE WHEN lsn < 'FFFFFFFF/0' THEN lsn + 16 END, lsn::text, ok, ok IS UNKNOWN FROM vals WHERE id % 61 = 0 OR id > 1000 ORDER BY id;

SELECT min(lsn), max(lsn), bool_and(ok), bool_or(ok), every(ok), count(ok) FROM vals;

--@ error 22P02
SELECT 'G/0'::pg_lsn;

--@ error 22P02
SELECT 'maybe'::bool;

--@ error 22003
SELECT '40000'::smallint;

--@ error 22P02
SELECT '12abc'::int;

-- Ordered-set aggregates and window functions over these types.
SELECT percentile_disc(0.5) WITHIN GROUP (ORDER BY addr), percentile_disc(ARRAY[0.1, 0.9]) WITHIN GROUP (ORDER BY uid),
       mode() WITHIN GROUP (ORDER BY mood), mode() WITHIN GROUP (ORDER BY span),
       percentile_cont(0.25) WITHIN GROUP (ORDER BY dur), rank('10.5.0.0'::inet) WITHIN GROUP (ORDER BY addr)
FROM vals;

SELECT id, mood, row_number() OVER w, rank() OVER w, lag(addr) OVER w, first_value(mac) OVER w,
       nth_value(bits, 2) OVER w, ntile(3) OVER w, cume_dist() OVER w
FROM vals WHERE id <= 24 WINDOW w AS (PARTITION BY mood ORDER BY addr, id) ORDER BY mood, addr, id;

-- Parameters: input functions and parameter type inference.
--@ bind 3001 10.9.8.7/12 10.0.0.0/8 'aa-bb-cc-dd-ee-ff' 10110011 '{"via": "bind", "n": [1, 2]}' '$.n[*]' '[1,5)' '(bound,7)' 'ünï bound' happy '{a,"b c"}' 'x:1 y:2' '\xcafe' 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11' '$4.50' 0/AB
INSERT INTO vals (id, addr, net, mac, bits, docb, path, span, pr, label, mood, tags, tsv, blob, uid, cash, lsn)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17) RETURNING *;

--@ binary
--@ bind 3002 '::ffff:1.2.3.4/120' NULL '{[1,2),[4,8)}' '{"(p,1)","(q,)"}' 1.5e-3 ok
INSERT INTO vals (id, addr, net, spans, prs, amount, mood) VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id, addr, spans, prs, amount, mood;

--@ bind 10.0.0.0/8
SELECT id, addr FROM vals WHERE addr << $1 ORDER BY addr, id LIMIT 10;

--@ bind '{"meta": {"level": 3, "even": true}}' 2
SELECT id, docb -> 'meta' FROM vals WHERE docb @> $1 AND id % $2 = 0 ORDER BY id LIMIT 8;

--@ error 0A000
--@ bind '(k3,20)'
SELECT id, pr FROM vals WHERE pr = $1 ORDER BY id;

--@ bind '(k3,20)'
SELECT id, pr FROM vals WHERE pr = $1::pair ORDER BY id;

--@ binary
--@ bind 01:02:03:04:05:06:07:08 1101 '[2,9]' 'ünï%' 'w1 & shared'
SELECT $1::macaddr8, $2::varbit, $3::int4range, $4::text, $5::tsquery,
       (SELECT count(*) FROM vals WHERE label ILIKE $4), (SELECT count(*) FROM vals WHERE tsv @@ $5::tsquery);

--@ error 22P02
--@ bind 'not an inet'
SELECT $1::inet;

--@ error 22P02
--@ bind 3003 '(missing'
INSERT INTO vals (id, pr) VALUES ($1, $2);

--@ error 22P02
--@ bind '{"a": tru}'
SELECT $1::jsonb;

-- Casts in both directions.
SELECT addr::text::inet = addr, net::inet::cidr = net, mac::text::macaddr = mac, mac8::text::macaddr8 = mac8,
       bits::varbit::bit(8) = bits, vbits::text::varbit = vbits, docb::text::jsonb = docb, doc::jsonb::json::text,
       path::text::jsonpath::text = path::text, span::text::int4range = span, spans::text::int4multirange = spans,
       pr::text::pair = pr, prs::text::pair[] = prs, uid::text::uuid = uid, cash::numeric::money = cash,
       mood::text::mood = mood, tags::text::text[] = tags, tsv::text::tsvector = tsv, tq::text::tsquery = tq,
       lsn::text::pg_lsn = lsn, blob::text::bytea = blob, nm::text::name = nm, flag::text::char(3) = flag
FROM vals WHERE id IN (7, 20, 50, 1002, 1003, 1004, 1005) ORDER BY id;

SELECT count(*) FILTER (WHERE addr::text::inet = addr), count(*) FILTER (WHERE pr::text::pair = pr),
       count(*) FILTER (WHERE tsv::text::tsvector = tsv), count(*) FILTER (WHERE spans::text::int4multirange = spans),
       count(*) FILTER (WHERE docb::text::jsonb = docb), count(*) FILTER (WHERE vbits::text::varbit = vbits)
FROM vals;

SELECT 42::bit(8)::int, B'1010'::varbit::bit(4), 'abc'::bytea::text, uid::text::bytea, pg_lsn(4294967297::numeric),
       mac::macaddr8::macaddr, flag::varchar(1), '  x  '::char(5)::text || '|', 'tq'::name::varchar
FROM vals WHERE id = 1003;

--@ error 42846
SELECT addr::macaddr FROM vals WHERE id = 1;

--@ error 42846
SELECT span::numrange FROM vals WHERE id = 1;

-- COPY out in every format.
COPY (SELECT id, addr, net, mac, mac8, bits, vbits, doc, path, span, spans, pr, prs, uid, cash, label, code, flag,
             nm, blob, mood, tags, tsv, tq, lsn, ok FROM vals WHERE id % 30 = 0 OR id > 1000 ORDER BY id) TO STDOUT;

COPY (SELECT id, addr, docb, nspan, pr, prs, label, blob, tags, tsv FROM vals WHERE id % 45 = 0 OR id > 1000 ORDER BY id)
TO STDOUT (FORMAT csv, HEADER, FORCE_QUOTE (label));

COPY (SELECT * FROM vals WHERE id % 40 = 0 OR id > 1000 ORDER BY id) TO STDOUT (FORMAT binary);

COPY vals (id, addr, label, docb) TO STDOUT (DELIMITER '|', NULL '<null>');

-- COPY round trips through server files, and a comparison view.
CREATE TABLE vals_copy (LIKE vals);
CREATE VIEW copy_diff AS
    (SELECT 'missing' AS side, id, addr, net, mac, mac8, bits, vbits, doc::text AS doc, docb, path::text AS path,
            span, spans, nspan, pr, prs, uid, amount, cash, label, code, flag, nm, blob, day, at, atz, dur, mood,
            tags, tsv, tq, lsn, ok FROM vals
     EXCEPT
     SELECT 'missing', id, addr, net, mac, mac8, bits, vbits, doc::text, docb, path::text, span, spans, nspan,
            pr, prs, uid, amount, cash, label, code, flag, nm, blob, day, at, atz, dur, mood, tags, tsv, tq, lsn, ok
     FROM vals_copy)
    UNION ALL
    (SELECT 'extra', id, addr, net, mac, mac8, bits, vbits, doc::text, docb, path::text, span, spans, nspan,
            pr, prs, uid, amount, cash, label, code, flag, nm, blob, day, at, atz, dur, mood, tags, tsv, tq, lsn, ok
     FROM vals_copy
     EXCEPT
     SELECT 'extra', id, addr, net, mac, mac8, bits, vbits, doc::text, docb, path::text, span, spans, nspan,
            pr, prs, uid, amount, cash, label, code, flag, nm, blob, day, at, atz, dur, mood, tags, tsv, tq, lsn, ok
     FROM vals);

COPY vals TO '@RUN@/vals.txt';
COPY vals_copy FROM '@RUN@/vals.txt';
SELECT side, id FROM copy_diff ORDER BY side, id;
SELECT count(*) FROM vals_copy;

TRUNCATE vals_copy;
COPY vals TO '@RUN@/vals.csv' (FORMAT csv, HEADER, NULL 'NULL');
COPY vals_copy FROM '@RUN@/vals.csv' (FORMAT csv, HEADER, NULL 'NULL');
SELECT side, id FROM copy_diff ORDER BY side, id;

TRUNCATE vals_copy;
COPY vals TO '@RUN@/vals.bin' (FORMAT binary);
COPY vals_copy FROM '@RUN@/vals.bin' (FORMAT binary);
SELECT side, id FROM copy_diff ORDER BY side, id;
SELECT count(*), sum(length(label)), sum(length(blob)) FROM vals_copy;

-- COPY in from STDIN: hand-written rows, compared with the same rows inserted as literals.
INSERT INTO vals (id, addr, net, mac, bits, vbits, docb, span, pr, prs, uid, label, blob, mood, tags, tsv) VALUES
(2001, '192.168.1.10/24', '192.168.1.0/24', 'aa:bb:cc:dd:ee:ff', B'10101010', B'1101', '{"a": [1, 2, {"b": null}]}',
 '[3,7)', '(alpha,1)', '{"(x,1)","(\"y z\",2)"}', 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11', 'Grüße, 世界', '\x00ff10',
 'happy', '{red,"two words",NULL}', '''fat'':1A ''rat'':2'),
(2002, '::1/128', '::/0', '01-02-03-04-05-06', B'00000001', B'', '{"k": "v,w"}', 'empty', '("a,b",)', '{}',
 '00000000-0000-0000-0000-000000000000', '', '\x', 'sad', '{}', ''),
(2003, '10.0.0.1', NULL, NULL, B'11111111', NULL, 'null', '(,5]', NULL, '{NULL}', NULL, 'line1
line2 "quoted"', NULL, 'ecstatic', '{"a,b"}', 'one two:3');

TRUNCATE vals_copy;

COPY vals_copy (id, addr, net, mac, bits, vbits, docb, span, pr, prs, uid, label, blob, mood, tags, tsv) FROM STDIN (DELIMITER '|');
2001|192.168.1.10/24|192.168.1.0/24|aa:bb:cc:dd:ee:ff|10101010|1101|{"a": [1, 2, {"b": null}]}|[3,7)|(alpha,1)|{"(x,1)","(\\"y z\\",2)"}|a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11|Grüße, 世界|\\x00ff10|happy|{red,"two words",NULL}|'fat':1A 'rat':2
\.

COPY vals_copy (id, addr, net, mac, bits, vbits, docb, span, pr, prs, uid, label, blob, mood, tags, tsv) FROM STDIN (FORMAT csv);
2002,::1/128,::/0,01-02-03-04-05-06,00000001,"","{""k"": ""v,w""}",empty,"(""a,b"",)",{},00000000-0000-0000-0000-000000000000,"",\x,sad,{},""
2003,10.0.0.1,,,11111111,,null,"(,5]",,{NULL},,"line1
line2 ""quoted""",,ecstatic,"{""a,b""}",one two:3
\.

SELECT id, addr, vbits, docb, span, pr, prs, label, blob, tags, tsv FROM vals_copy ORDER BY id;

(SELECT id, addr, net, mac, bits, vbits, docb, span, pr, prs, uid, label, blob, mood, tags, tsv FROM vals_copy
 EXCEPT
 SELECT id, addr, net, mac, bits, vbits, docb, span, pr, prs, uid, label, blob, mood, tags, tsv FROM vals WHERE id BETWEEN 2001 AND 2003)
UNION ALL
(SELECT id, addr, net, mac, bits, vbits, docb, span, pr, prs, uid, label, blob, mood, tags, tsv FROM vals WHERE id BETWEEN 2001 AND 2003
 EXCEPT
 SELECT id, addr, net, mac, bits, vbits, docb, span, pr, prs, uid, label, blob, mood, tags, tsv FROM vals_copy)
ORDER BY id;

--@ error 22P02
COPY vals_copy (id, addr, mac) FROM STDIN (FORMAT csv);
2004,10.0.0.2,01:02:03:04:05:06
2005,10.0.0.300,01:02:03:04:05:06
\.

--@ error 22P02
COPY vals_copy (id, span, mood) FROM STDIN;
2006	[1,2)	happy
2007	[1,2)	elated
\.

SELECT count(*) FROM vals_copy WHERE id > 2003;

-- Indexes on every type that has an operator class.
CREATE INDEX vals_addr_btree ON vals (addr);
CREATE INDEX vals_addr_gist ON vals USING gist (addr inet_ops);
CREATE INDEX vals_net_spgist ON vals USING spgist (net);
CREATE INDEX vals_addr_brin ON vals USING brin (addr inet_inclusion_ops) WITH (pages_per_range = 1);
CREATE INDEX vals_mac_hash ON vals USING hash (mac);
CREATE INDEX vals_mac8_brin ON vals USING brin (mac8 macaddr8_minmax_multi_ops);
CREATE INDEX vals_bits_btree ON vals (bits, vbits);
CREATE INDEX vals_docb_gin ON vals USING gin (docb);
CREATE INDEX vals_docb_pathops ON vals USING gin (docb jsonb_path_ops);
CREATE INDEX vals_docb_hash ON vals USING hash (docb);
CREATE INDEX vals_span_gist ON vals USING gist (span);
CREATE INDEX vals_span_spgist ON vals USING spgist (span);
CREATE INDEX vals_spans_gist ON vals USING gist (spans);
CREATE INDEX vals_nspan_brin ON vals USING brin (nspan) WITH (pages_per_range = 2);
CREATE INDEX vals_pr_btree ON vals (pr);
CREATE INDEX vals_uid_btree ON vals (uid);
CREATE INDEX vals_uid_brin ON vals USING brin (uid uuid_bloom_ops);
CREATE INDEX vals_label_pattern ON vals (label text_pattern_ops);
CREATE INDEX vals_label_icu ON vals (label COLLATE "und-x-icu");
CREATE INDEX vals_mood_hash ON vals USING hash (mood);
CREATE INDEX vals_tags_gin ON vals USING gin (tags);
CREATE INDEX vals_tsv_gin ON vals USING gin (tsv);
CREATE INDEX vals_tsv_gist ON vals USING gist (tsv);
CREATE INDEX vals_tq_gist ON vals USING gist (tq);
CREATE INDEX vals_lsn_btree ON vals (lsn);
CREATE UNIQUE INDEX vals_code_uniq ON vals (code);

--@ error 42704
CREATE INDEX vals_doc_btree ON vals (doc);

--@ error 23505
INSERT INTO vals (id, code) VALUES (5000, 'C0001');

ANALYZE vals;

SELECT indexrelid::regclass, indisunique, indnatts, indclass::regclass[]::text
FROM pg_index WHERE indrelid = 'vals'::regclass ORDER BY indexrelid::regclass::text;

-- Row estimates come from the ported selectivity code.
EXPLAIN SELECT id FROM vals WHERE addr << '10.0.0.0/8';
EXPLAIN SELECT id FROM vals WHERE span && '[10,20)';
EXPLAIN SELECT id FROM vals WHERE spans @> 100;
EXPLAIN SELECT id FROM vals WHERE label LIKE 'Item 1%';
EXPLAIN SELECT id FROM vals WHERE tags @> '{t1}';
EXPLAIN SELECT id FROM vals WHERE docb @> '{"meta": {"level": 1}}';
EXPLAIN SELECT id FROM vals WHERE tsv @@ 'w3 & shared';

SET enable_seqscan = off;

EXPLAIN (COSTS OFF) SELECT id, addr FROM vals WHERE addr << '10.0.0.0/8' ORDER BY addr, id;
SELECT id, addr FROM vals WHERE addr << '10.0.0.0/8' ORDER BY addr, id LIMIT 12;
SELECT id, net FROM vals WHERE net >>= '192.168.2.7' ORDER BY id;
EXPLAIN (COSTS OFF) SELECT id FROM vals WHERE net >>= '192.168.2.7';
EXPLAIN (COSTS OFF) SELECT id FROM vals WHERE mac = '00:00:00:00:4d:f6';
SELECT id, mac FROM vals WHERE mac = (SELECT mac FROM vals WHERE id = 1) ORDER BY id;
SELECT id, bits, vbits FROM vals WHERE bits BETWEEN B'00010000' AND B'00010100' ORDER BY bits, vbits, id;
EXPLAIN (COSTS OFF) SELECT id FROM vals WHERE docb @> '{"meta": {"level": 3}}';
SELECT id FROM vals WHERE docb @> '{"meta": {"level": 3, "even": false}}' ORDER BY id LIMIT 10;
SELECT id FROM vals WHERE docb @? '$.tags[*] ? (@ == "t4")' AND docb ? 'meta' ORDER BY id LIMIT 10;
SELECT id FROM vals WHERE docb = '{"id": 20, "dup": 2}' ORDER BY id;
EXPLAIN (COSTS OFF) SELECT id FROM vals WHERE span && '[100,104)';
SELECT id, span FROM vals WHERE span && '[100,104)' ORDER BY id;
SELECT id, spans FROM vals WHERE spans && '{[200,202)}' ORDER BY id;
SELECT id, nspan FROM vals WHERE nspan @> 50.0 ORDER BY id;
SELECT id, pr FROM vals WHERE pr > '(k8,)'::pair AND pr < '(k9,)'::pair ORDER BY pr, id LIMIT 10;
SELECT id, uid FROM vals WHERE uid = md5('77')::uuid ORDER BY id;
EXPLAIN (COSTS OFF) SELECT id FROM vals WHERE label LIKE 'école 2%';
SELECT id, label FROM vals WHERE label LIKE 'école 2%' ORDER BY id;
SELECT id, label FROM vals WHERE label COLLATE "und-x-icu" > 'zzz' ORDER BY label COLLATE "und-x-icu", id LIMIT 6;
SELECT id FROM vals WHERE tags @> '{t4,t6}' ORDER BY id;
SELECT id FROM vals WHERE tsv @@ 'w7 & w2' ORDER BY id;
SELECT id, tq FROM vals WHERE tq @> 'w5' ORDER BY id LIMIT 8;
SELECT id, lsn FROM vals WHERE lsn > '20/0' ORDER BY lsn, id LIMIT 6;
SELECT id FROM vals WHERE mood = 'meh' ORDER BY id LIMIT 10;

-- Change values in place; the indexes follow.
UPDATE vals SET addr = addr + 256, vbits = CASE WHEN length(vbits) < 16 THEN vbits || B'1' ELSE substring(vbits FROM 2) END, docb['meta']['level'] = '99', span = span * '[0,100)',
       pr.v = (pr).v + 1000, prs[1].k = 'changed', tags[3] = 'new', tsv = setweight(tsv, 'B'),
       blob = set_byte(blob, 0, 255), mood = 'happy', cash = cash + '1.00', lsn = lsn + 1, bits = ~bits
WHERE id % 10 = 3 AND id < 100;

SELECT id, addr, vbits, docb -> 'meta', span, pr, prs, tags, tsv, blob, mood, cash, lsn, bits
FROM vals WHERE id % 10 = 3 AND id < 100 ORDER BY id;

SELECT id, addr FROM vals WHERE addr << '10.0.0.0/8' ORDER BY addr, id LIMIT 12;
SELECT id FROM vals WHERE docb @> '{"meta": {"level": 99}}' ORDER BY id;
SELECT id, span FROM vals WHERE span && '[20,40)' ORDER BY id;
SELECT id, tags FROM vals WHERE tags @> '{new}' ORDER BY id;
SELECT id FROM vals WHERE tsv @@ 'w3:B' ORDER BY id;

UPDATE vals SET label = upper(label COLLATE "und-x-icu"), code = lower(code) WHERE id BETWEEN 1 AND 6 RETURNING id, label, code;

--@ error 23505
UPDATE vals SET code = 'c0002' WHERE id = 7;

DELETE FROM vals WHERE id % 100 = 0 RETURNING id, addr, mood;

RESET enable_seqscan;

SELECT id, addr, pr, mood, tags FROM vals WHERE id BETWEEN 95 AND 105 ORDER BY id;

SELECT count(*), count(DISTINCT addr), count(DISTINCT pr), count(DISTINCT tsv), count(DISTINCT span),
       count(DISTINCT uid), count(DISTINCT docb), count(DISTINCT blob)
FROM vals;
