-- SQL/JSON as a reporting application uses it.  A few hundred computed
-- documents (orders with nested lines, customers with optional fields, and a
-- set of deliberately odd documents) are kept as both json and jsonb, and
-- then queried with the SQL/JSON query functions, JSON_TABLE, the
-- constructors, IS JSON, jsonpath in depth, the older json/jsonb function
-- families on the same data for cross-checking, subscripting, and GIN
-- indexes.
--
-- Of the JSON code, json.c, jsonb_op.c, jsonb_gin.c, jsonbsubs.c and
-- jsonpath.c are ported; jsonb.c, jsonb_util.c, jsonfuncs.c,
-- jsonpath_exec.c and the jsonpath grammar are not yet.

CREATE TABLE docs (
    id    int PRIMARY KEY,
    kind  text NOT NULL,
    doc   json,
    docb  jsonb
);

-- Two hundred and forty orders.  Every fifth has no lines, every third
-- customer has no email, some have an explicit null phone, the discount is
-- a number, a string or missing, and the priority a number or a word.
INSERT INTO docs (id, kind, doc)
SELECT g, 'order',
       json_build_object(
         'order_id', 1000 + g,
         'status', (ARRAY['new', 'paid', 'shipped', 'cancelled', 'returned'])[1 + g % 5],
         'placed', to_char(date '2024-01-01' + g * 3, 'YYYY-MM-DD'),
         'placed_at', to_char(timestamp '2024-01-01 08:00' + g * interval '17 hours 13 minutes',
                              'YYYY-MM-DD"T"HH24:MI:SS')
                      || (ARRAY['+02:00', '-05:30', '', 'Z'])[1 + g % 4],
         'customer', json_strip_nulls(json_build_object(
                       'id', g % 37,
                       'name', 'Customer ' || g % 37,
                       'email', CASE WHEN g % 3 <> 0 THEN 'c' || g % 37 || '@example.com' END,
                       'phone', CASE WHEN g % 7 = 0 THEN '+1-555-' || lpad((g * 37 % 10000)::text, 4, '0') END)),
         'phone', CASE WHEN g % 11 = 0 THEN NULL ELSE 'x' || g END,
         'discount', CASE g % 6 WHEN 0 THEN to_json(0.1) WHEN 1 THEN to_json('10%'::text)
                                WHEN 2 THEN to_json(g % 4) ELSE NULL END,
         'priority', CASE WHEN g % 9 = 0 THEN to_json('high'::text) ELSE to_json(g % 3) END,
         'weight_kg', (g * 0.0137)::float8,
         'lines', coalesce((SELECT json_agg(json_build_object(
                         'line', l,
                         'sku', 'SKU-' || lpad(((g * 7 + l * 13) % 50)::text, 3, '0'),
                         'qty', 1 + (g + l) % 6,
                         'price', round(((g * 31 + l * 17) % 2000) / 7.0, 2),
                         'tags', CASE (g + l) % 4 WHEN 0 THEN '[]'::json
                                   WHEN 1 THEN json_build_array('gift')
                                   WHEN 2 THEN json_build_array('fragile', 'heavy')
                                   ELSE json_build_array('sale', 'gift', 'bulk') END,
                         'options', CASE WHEN l % 2 = 0 THEN json_build_object('color', 'red', 'size', l)
                                         ELSE json_build_object() END) ORDER BY l)
                       FROM generate_series(1, g % 5) l), '[]'::json),
         'total', coalesce((SELECT sum((1 + (g + l) % 6) * round(((g * 31 + l * 17) % 2000) / 7.0, 2))
                            FROM generate_series(1, g % 5) l), 0))
FROM generate_series(1, 240) g;

-- Fifty customers: optional vip flag, address that is an object, null or
-- missing, phones arrays of length zero to three, a float score.
INSERT INTO docs (id, kind, doc)
SELECT g, 'customer',
       json_strip_nulls(json_build_object(
         'customer_id', g - 240,
         'name', CASE g % 4 WHEN 0 THEN 'Zoë ' WHEN 1 THEN 'José ' WHEN 2 THEN '山田 ' ELSE 'Ann ' END || (g - 240),
         'since', to_char(timestamp '2019-03-01 09:15:00' + g * interval '11 days 3 hours', 'YYYY-MM-DD HH24:MI:SS')
                  || CASE WHEN g % 2 = 0 THEN '+01:00' ELSE '' END,
         'vip', CASE WHEN g % 3 = 0 THEN g % 2 = 0 END,
         'address', CASE WHEN g % 5 <> 0 THEN json_build_object('city', (ARRAY['Oslo', 'Lima', 'Pune', 'Kyiv'])[1 + g % 4],
                                                               'zip', lpad((g * 97 % 100000)::text, 5, '0')) END,
         'phones', (SELECT coalesce(json_agg('+47 ' || (g * 1000 + p) ORDER BY p), '[]'::json)
                    FROM generate_series(1, g % 4) p),
         'score', (g * 0.1)::float8 / 3))
FROM generate_series(241, 290) g;

-- The odd ones.
INSERT INTO docs (id, kind, doc) VALUES
 (301, 'odd', '{}'),
 (302, 'odd', '[]'),
 (303, 'odd', 'null'),
 (304, 'odd', '"just a string"'),
 (305, 'odd', '42'),
 (306, 'odd', 'true'),
 (307, 'odd', '{"k": 1, "k": 2, "k": {"k": 3, "k": [4]}}'),
 (308, 'odd', '{"n": [1e308, -1e308, 1.7976931348623157e308, 5e-324, 1e-400, 1e400, 123456789012345678901234567890.123456789, -0, 0.0, -0.0, 1E+2, 0.1e-1]}'),
 (309, 'odd', '{"u": "é中😀", "esc": "tab\tnl\nq\"bs\\sl\/", "raw": "é中😀"}'),
 (310, 'odd', '{"nul": "a\u0000b", "ok": 1}'),
 (311, 'odd', '{"d": "2024-02-29", "t": "12:34:56.789", "ts": "2024-02-29 12:34:56", "tstz": "2024-02-29T12:34:56+05:30", "bad": "2023-02-29", "ttz": "12:34:56+03", "odd": "29/02/2024 23.59"}'),
 (312, 'odd', '{"a": null, "b": [null], "c": [[], {}, [[]], [{}]], "": "empty key", " ": "space key", "a.b": "dot key", "$": "dollar"}'),
 (313, 'odd', '{"arr": [5, 3, 9, 1, 7, 2]}'),
 (314, 'odd', '{"mixed": [1, "2", true, null, 3.5, "x", [4], {"v": 5}, -7, "2024-01-01"]}'),
 (315, 'odd', '  {  "spaced"  :  [ 1 ,2 ]  ,"tight":{}}  ');

INSERT INTO docs (id, kind, doc)
SELECT 316, 'odd', (repeat('[', 120) || '"bottom"' || repeat(']', 120))::json
UNION ALL
SELECT 317, 'odd', (repeat('{"a": ', 60) || '1' || repeat('}', 60))::json
UNION ALL
SELECT 318, 'odd', json_build_object('long', repeat('abcdefghij', 3000), 'short', 'x');

-- jsonb of everything but the document holding \u0000, which jsonb refuses.
--@ error 22P05
UPDATE docs SET docb = doc::jsonb;

UPDATE docs SET docb = doc::jsonb WHERE id <> 310;

ANALYZE docs;

SELECT kind, count(*), count(docb), min(id), max(id) FROM docs GROUP BY kind ORDER BY kind;

-- json keeps the text as written; jsonb normalises it.
SELECT id, doc::text, docb::text, json_typeof(doc), jsonb_typeof(docb)
FROM docs WHERE kind = 'odd' AND id NOT IN (316, 317, 318) ORDER BY id;

SELECT id, length(doc::text), length(docb::text), jsonb_typeof(docb), docb #>> '{long}' = repeat('abcdefghij', 3000)
FROM docs WHERE id IN (316, 317, 318) ORDER BY id;

SELECT id, doc, docb FROM docs WHERE id IN (1, 2, 5, 9, 241, 245) ORDER BY id;

-- The duplicate keys: json keeps every one, jsonb the last.
SELECT doc -> 'k', doc ->> 'k', docb -> 'k', docb #> '{k,k}', json_object_keys(doc)
FROM docs WHERE id = 307;

--@ error 22P05
SELECT doc ->> 'nul' FROM docs WHERE id = 310;

--@ error 22P05
SELECT doc -> 'ok' FROM docs WHERE id = 310;

SELECT doc::text, json_typeof(doc), doc IS JSON OBJECT, length(doc::text) FROM docs WHERE id = 310;

--------------------------------------------------------------------------
-- JSON_VALUE
--------------------------------------------------------------------------

SELECT id,
       JSON_VALUE(docb, '$.order_id' RETURNING int) AS order_id,
       JSON_VALUE(docb, '$.status') AS status,
       JSON_VALUE(docb, '$.customer.email') AS email,
       JSON_VALUE(docb, '$.lines[0].price' RETURNING numeric(10,1)) AS first_price,
       JSON_VALUE(docb, '$.placed' RETURNING date) AS placed,
       JSON_VALUE(docb, '$.placed_at' RETURNING timestamptz) AS placed_at,
       JSON_VALUE(docb, '$.weight_kg' RETURNING float8) AS weight
FROM docs WHERE kind = 'order' AND id % 20 IN (1, 4) ORDER BY id;

SELECT id,
       JSON_VALUE(docb, '$.customer.email' DEFAULT 'none' ON EMPTY) AS email,
       JSON_VALUE(docb, '$.customer.phone' NULL ON EMPTY) AS phone,
       JSON_VALUE(docb, '$.phone') AS top_phone,
       JSON_VALUE(docb, '$.discount' RETURNING numeric DEFAULT -1 ON ERROR) AS discount,
       JSON_VALUE(docb, '$.priority' RETURNING int DEFAULT 99 ON ERROR) AS priority,
       JSON_VALUE(docb, '$.lines' DEFAULT '<array>' ON ERROR) AS lines
FROM docs WHERE kind = 'order' AND id BETWEEN 6 AND 14 ORDER BY id;

-- The defaults are NULL ON EMPTY and NULL ON ERROR.
SELECT JSON_VALUE(docb, '$.lines'), JSON_VALUE(docb, '$.missing'), JSON_VALUE(docb, '$.status' RETURNING int),
       JSON_VALUE(docb, 'strict $.missing'), JSON_VALUE(docb, '$.lines[*].sku')
FROM docs WHERE id = 3;

--@ error 22035
SELECT JSON_VALUE(docb, '$.customer.email' ERROR ON EMPTY) FROM docs WHERE id = 3;

--@ error 2203F
SELECT JSON_VALUE(docb, '$.lines' ERROR ON ERROR) FROM docs WHERE id = 3;

--@ error 22034
SELECT JSON_VALUE(docb, '$.lines[*].sku' ERROR ON ERROR) FROM docs WHERE id = 3;

--@ error 22P02
SELECT JSON_VALUE(docb, '$.status' RETURNING int ERROR ON ERROR) FROM docs WHERE id = 3;

--@ error 2203A
SELECT JSON_VALUE(docb, 'strict $.missing' ERROR ON ERROR) FROM docs WHERE id = 3;

--@ error 22001
SELECT JSON_VALUE(docb, '$.customer.name' RETURNING varchar(5) ERROR ON ERROR) FROM docs WHERE id = 3;

SELECT JSON_VALUE(docb, '$.customer.name' RETURNING varchar(5)),
       JSON_VALUE(docb, '$.customer.name' RETURNING varchar(5) DEFAULT 'long' ON ERROR),
       JSON_VALUE(docb, '$.customer.name' RETURNING char(12)),
       JSON_VALUE(docb, '$.customer.name' RETURNING name)
FROM docs WHERE id = 3;

-- An ON EMPTY default that does not fit the type is an error of its own.
--@ error 22P02
SELECT JSON_VALUE(docb, '$.missing' RETURNING int DEFAULT 'none' ON EMPTY) FROM docs WHERE id = 3;

--@ error 42804
SELECT JSON_VALUE(docb, '$.missing' DEFAULT id ON EMPTY) FROM docs WHERE id = 3;

--@ error 42601
SELECT JSON_VALUE(docb, '$.missing' EMPTY ARRAY ON EMPTY) FROM docs WHERE id = 3;

-- PASSING variables of several types.
SELECT id,
       JSON_VALUE(docb, '$.lines[$i].sku' PASSING 1 AS i) AS second_sku,
       JSON_VALUE(docb, '$.lines[$i].qty' PASSING id % 3 AS i RETURNING int) AS some_qty,
       JSON_VALUE(docb, '$ ? (@.status == $s).order_id' PASSING 'paid' AS s) AS paid_id,
       JSON_VALUE(docb, '$.placed ? (@.date() > $d)' PASSING date '2024-04-15' AS d) AS late,
       JSON_VALUE(docb, '$.total ? (@ > $min && @ < $max)' PASSING 500 AS min, 2000.5 AS max RETURNING numeric) AS mid_total,
       JSON_VALUE(docb, '$.missing ? (@ == $j)' PASSING jsonb '{"x": 1}' AS j) AS never
FROM docs WHERE kind = 'order' AND id BETWEEN 30 AND 44 ORDER BY id;

--@ error 42704
SELECT JSON_VALUE(docb, '$.lines[$i].sku' PASSING 1 AS j) FROM docs WHERE id = 3;

-- The same name twice: the last one wins.
SELECT JSON_VALUE(docb, '$.lines[$x].line' PASSING 0 AS x, 1 AS x) FROM docs WHERE id = 3;

-- RETURNING to many types, on the odd documents.
SELECT JSON_VALUE(docb, '$.d' RETURNING date), JSON_VALUE(docb, '$.t' RETURNING time),
       JSON_VALUE(docb, '$.ts' RETURNING timestamp(0)), JSON_VALUE(docb, '$.tstz' RETURNING timestamptz),
       JSON_VALUE(docb, '$.ttz' RETURNING timetz), JSON_VALUE(docb, '$.bad' RETURNING date),
       JSON_VALUE(docb, '$.d' RETURNING json), JSON_VALUE(docb, '$.d' RETURNING jsonb),
       JSON_VALUE(docb, '$.d' RETURNING bytea)
FROM docs WHERE id = 311;

--@ error 22008
SELECT JSON_VALUE(docb, '$.bad' RETURNING date ERROR ON ERROR) FROM docs WHERE id = 311;

SELECT JSON_VALUE(docb, '$.n[0]' RETURNING float8), JSON_VALUE(docb, '$.n[3]' RETURNING float8),
       JSON_VALUE(docb, '$.n[4]' RETURNING float8), JSON_VALUE(docb, '$.n[5]' RETURNING float8),
       JSON_VALUE(docb, '$.n[5]' RETURNING float4), JSON_VALUE(docb, '$.n[6]' RETURNING numeric),
       JSON_VALUE(docb, '$.n[6]' RETURNING bigint), JSON_VALUE(docb, '$.n[10]' RETURNING int),
       JSON_VALUE(docb, '$.n[7]'), JSON_VALUE(docb, '$.n[9]' RETURNING text), JSON_VALUE(docb, '$.n[11]' RETURNING real)
FROM docs WHERE id = 308;

--@ error 22003
SELECT JSON_VALUE(docb, '$.n[5]' RETURNING float8 ERROR ON ERROR) FROM docs WHERE id = 308;

--@ error 22003
SELECT JSON_VALUE(docb, '$.n[6]' RETURNING bigint ERROR ON ERROR) FROM docs WHERE id = 308;

SELECT JSON_VALUE(docb, '$.u'), JSON_VALUE(docb, '$.esc'), JSON_VALUE(docb, '$.raw' RETURNING bytea),
       JSON_VALUE(docb, '$.esc' RETURNING json), length(JSON_VALUE(docb, '$.u'))
FROM docs WHERE id = 309;

-- Booleans, domains, arrays.
CREATE DOMAIN positive_int AS int CHECK (VALUE > 0);

SELECT id, JSON_VALUE(docb, '$.vip' RETURNING bool), JSON_VALUE(docb, '$.vip' RETURNING text),
       JSON_VALUE(docb, '$.customer_id' RETURNING positive_int),
       JSON_VALUE(docb, '$.address.zip' RETURNING positive_int),
       JSON_VALUE(docb, '$.score' RETURNING numeric(6,4))
FROM docs WHERE kind = 'customer' AND id <= 250 ORDER BY id;

--@ error 23514
SELECT JSON_VALUE(jsonb '{"n": -3}', '$.n' RETURNING positive_int ERROR ON ERROR);

SELECT JSON_VALUE(jsonb '{"n": -3}', '$.n' RETURNING positive_int DEFAULT 1 ON ERROR),
       JSON_VALUE(jsonb '{"a": "{1,2,3}"}', '$.a' RETURNING int[]),
       JSON_VALUE(jsonb '{"a": [1,2,3]}', '$.a' RETURNING int[]);

--@ error 0A000
SELECT JSON_VALUE(jsonb '{"a": "(1,x)"}', '$.a' RETURNING record);

-- The json and text context items are turned into jsonb first.
SELECT JSON_VALUE(doc, '$.k'), JSON_VALUE(doc::text, '$.k.k'), JSON_VALUE(doc, '$.k.k[0]' RETURNING int)
FROM docs WHERE id = 307;

--@ error 22P05
SELECT JSON_VALUE(doc, '$.ok' NULL ON ERROR) FROM docs WHERE id = 310;

--@ error 22P02
SELECT JSON_VALUE('{"a": 1', '$.a');

--@ error 42846
SELECT JSON_VALUE(42, '$');

--------------------------------------------------------------------------
-- JSON_QUERY
--------------------------------------------------------------------------

SELECT id,
       JSON_QUERY(docb, '$.lines[*].sku') AS no_wrapper,
       JSON_QUERY(docb, '$.lines[*].sku' WITH WRAPPER) AS wrapped,
       JSON_QUERY(docb, '$.lines[*].sku' WITH CONDITIONAL WRAPPER) AS conditional,
       JSON_QUERY(docb, '$.lines[*].tags' WITH UNCONDITIONAL ARRAY WRAPPER) AS tags,
       JSON_QUERY(docb, '$.lines[0].options') AS options
FROM docs WHERE kind = 'order' AND id BETWEEN 50 AND 59 ORDER BY id;

SELECT id,
       JSON_QUERY(docb, '$.status') AS keep,
       JSON_QUERY(docb, '$.status' KEEP QUOTES) AS keep2,
       JSON_QUERY(docb, '$.status' OMIT QUOTES) AS omit,
       JSON_QUERY(docb, '$.status' RETURNING text OMIT QUOTES ON SCALAR STRING) AS omit_text,
       JSON_QUERY(docb, '$.order_id' RETURNING int OMIT QUOTES) AS id_int,
       JSON_QUERY(docb, '$.placed' RETURNING date OMIT QUOTES) AS placed,
       JSON_QUERY(docb, '$.placed' RETURNING date) AS placed_quoted
FROM docs WHERE kind = 'order' AND id BETWEEN 60 AND 64 ORDER BY id;

--@ error 42601
SELECT JSON_QUERY(docb, '$.lines[*].sku' WITH WRAPPER OMIT QUOTES) FROM docs WHERE id = 3;

--@ error 22034
SELECT JSON_QUERY(docb, '$.lines[*].sku' ERROR ON ERROR) FROM docs WHERE id = 3;

--@ error 22007
SELECT JSON_QUERY(docb, '$.status' RETURNING date ERROR ON ERROR) FROM docs WHERE id = 3;

SELECT JSON_QUERY(docb, '$.placed' RETURNING date ERROR ON ERROR) FROM docs WHERE id = 3;

SELECT id,
       JSON_QUERY(docb, '$.lines[*] ? (@.qty > 4)' WITH WRAPPER EMPTY ARRAY ON EMPTY) AS big_lines,
       JSON_QUERY(docb, '$.customer.email' EMPTY OBJECT ON EMPTY) AS email_or_obj,
       JSON_QUERY(docb, '$.customer.email' DEFAULT '"no email"' ON EMPTY) AS email_or_default,
       JSON_QUERY(docb, '$.lines[*].qty' EMPTY ARRAY ON ERROR) AS qtys,
       JSON_QUERY(docb, '$.lines[*].qty' EMPTY OBJECT ON ERROR) AS qtys2,
       JSON_QUERY(docb, '$.lines[*].qty' NULL ON EMPTY DEFAULT '"too many"' ON ERROR) AS qtys3
FROM docs WHERE kind = 'order' AND id BETWEEN 70 AND 79 ORDER BY id;

--@ error 22035
SELECT JSON_QUERY(docb, '$.lines[*] ? (@.qty > 100)' ERROR ON EMPTY) FROM docs WHERE id = 3;

--@ error 22035
SELECT JSON_QUERY(docb, '$.lines[*] ? (@.qty > 100)' WITH WRAPPER ERROR ON EMPTY) FROM docs WHERE id = 3;

SELECT JSON_QUERY(docb, '$.lines[*] ? (@.qty > 100)' WITH WRAPPER),
       JSON_QUERY(docb, 'lax $.customer.name[*]' WITH CONDITIONAL WRAPPER),
       JSON_QUERY(docb, '$.lines.size()'),
       JSON_QUERY(docb, '$.lines[*].price.floor()' WITH WRAPPER)
FROM docs WHERE id = 3;

-- RETURNING with FORMAT JSON and to non-json types.
SELECT JSON_QUERY(docb, '$.customer' RETURNING json),
       JSON_QUERY(docb, '$.customer' RETURNING text),
       JSON_QUERY(docb, '$.customer' RETURNING bytea FORMAT JSON),
       JSON_QUERY(docb, '$.customer' RETURNING varchar(10)),
       JSON_QUERY(docb, '$.customer.name' RETURNING varchar(4) OMIT QUOTES),
       JSON_QUERY(docb, '$.lines[*].qty' RETURNING int[] WITH WRAPPER)
FROM docs WHERE id = 3;

--@ error 22001
SELECT JSON_QUERY(docb, '$.customer' RETURNING varchar(10) ERROR ON ERROR) FROM docs WHERE id = 3;

--@ error 0A000
SELECT JSON_QUERY(docb, '$.customer' RETURNING json FORMAT JSON ENCODING UTF16) FROM docs WHERE id = 3;

--@ error 22P02
SELECT JSON_QUERY(docb, '$.lines[*].sku' RETURNING int[] WITH WRAPPER ERROR ON ERROR) FROM docs WHERE id = 3;

SELECT JSON_QUERY(jsonb '"{1,2}"', '$' RETURNING int[] OMIT QUOTES),
       JSON_QUERY(jsonb '"[1,2]"', '$' RETURNING jsonb OMIT QUOTES),
       JSON_QUERY(jsonb '"[1,2]"', '$' RETURNING jsonb KEEP QUOTES),
       JSON_QUERY(jsonb '"not json"', '$' RETURNING jsonb OMIT QUOTES),
       JSON_QUERY(jsonb '["a", "b"]', '$[*]' RETURNING text WITH CONDITIONAL WRAPPER);

--@ error 22P02
SELECT JSON_QUERY(jsonb '"not json"', '$' RETURNING jsonb OMIT QUOTES ERROR ON ERROR);

--------------------------------------------------------------------------
-- JSON_EXISTS
--------------------------------------------------------------------------

SELECT JSON_EXISTS(docb, '$.customer.email') AS has_email,
       JSON_EXISTS(docb, '$.lines[*] ? (@.qty > $q)' PASSING 4 AS q) AS has_big,
       count(*)
FROM docs WHERE kind = 'order' GROUP BY 1, 2 ORDER BY 1, 2;

SELECT id,
       JSON_EXISTS(docb, 'strict $.customer.email') AS strict_email,
       JSON_EXISTS(docb, 'strict $.lines[3]') AS has_four,
       JSON_EXISTS(docb, 'lax $.lines[3]') AS lax_four,
       JSON_EXISTS(docb, '$.discount ? (@.type() == "string")') AS text_discount,
       JSON_EXISTS(docb, 'strict $.status.x' FALSE ON ERROR) AS f,
       JSON_EXISTS(docb, 'strict $.status.x' TRUE ON ERROR) AS t,
       JSON_EXISTS(docb, 'strict $.status.x' UNKNOWN ON ERROR) AS u,
       JSON_EXISTS(docb, 'strict $.status.x') AS dflt
FROM docs WHERE kind = 'order' AND id BETWEEN 80 AND 86 ORDER BY id;

--@ error 2203A
SELECT JSON_EXISTS(docb, 'strict $.status.x' ERROR ON ERROR) FROM docs WHERE id = 80;

--@ error 42704
SELECT JSON_EXISTS(docb, '$.lines[*] ? (@.qty > $q)' ERROR ON ERROR) FROM docs WHERE id = 81;

-- With no lines the filter, and the missing variable, are never reached.
SELECT JSON_EXISTS(docb, '$.lines[*] ? (@.qty > $q)' ERROR ON ERROR) FROM docs WHERE id = 80;

SELECT id FROM docs
WHERE JSON_EXISTS(docb, '$ ? (@.priority == "high" && @.discount.type() == "number")')
ORDER BY id;

SELECT id, JSON_EXISTS(docb, '$.n[*] ? (@ > 1e300)'), JSON_EXISTS(docb, '$.**.k'),
       JSON_EXISTS(docb, '$.c[*] ? (@.size() == 0)'), JSON_EXISTS(docb, '$')
FROM docs WHERE kind = 'odd' AND docb IS NOT NULL AND id < 316 ORDER BY id;

--------------------------------------------------------------------------
-- JSON_TABLE
--------------------------------------------------------------------------

-- Orders, their lines, and per line the tags and the options as sibling
-- nested paths.
SELECT d.id, jt.*
FROM docs d,
     JSON_TABLE(d.docb, '$' COLUMNS (
         order_id int PATH '$.order_id',
         status text,
         cust text PATH '$.customer.name',
         email text PATH '$.customer.email' DEFAULT 'n/a' ON EMPTY,
         NESTED PATH '$.lines[*]' COLUMNS (
             ln FOR ORDINALITY,
             sku text,
             qty int,
             price numeric(8,2),
             NESTED PATH '$.tags[*]' COLUMNS (tag_no FOR ORDINALITY, tag text PATH '$'),
             NESTED PATH '$.options.*' COLUMNS (opt text PATH '$')))) jt
WHERE d.kind = 'order' AND d.id BETWEEN 1 AND 7
ORDER BY d.id, jt.ln NULLS FIRST, jt.tag_no NULLS FIRST, jt.opt NULLS FIRST;

-- FORMAT JSON, EXISTS and quotes in columns.
SELECT d.id, jt.*
FROM docs d,
     JSON_TABLE(d.docb, '$' COLUMNS (
         row_no FOR ORDINALITY,
         lines jsonb FORMAT JSON PATH '$.lines',
         skus jsonb PATH '$.lines[*].sku' WITH WRAPPER,
         first_tag text FORMAT JSON PATH '$.lines[0].tags[0]',
         first_tag_bare text FORMAT JSON PATH '$.lines[0].tags[0]' OMIT QUOTES,
         cust json PATH '$.customer',
         has_email bool EXISTS PATH '$.customer.email',
         has_email_int int EXISTS PATH '$.customer.email',
         has_email_text text EXISTS PATH '$.customer.email',
         strict_x bool EXISTS PATH 'strict $.status.x' UNKNOWN ON ERROR)) jt
WHERE d.kind = 'order' AND d.id BETWEEN 10 AND 13
ORDER BY d.id;

-- Column-level ON EMPTY and ON ERROR.
SELECT d.id, jt.*
FROM docs d,
     JSON_TABLE(d.docb, '$' COLUMNS (
         prio int PATH '$.priority' NULL ON ERROR,
         prio2 int PATH '$.priority' DEFAULT -1 ON ERROR,
         disc numeric PATH '$.discount' DEFAULT 0 ON EMPTY DEFAULT -1 ON ERROR,
         phone text PATH '$.phone' DEFAULT 'unknown' ON EMPTY,
         tags jsonb PATH '$.lines[*].tags' EMPTY ARRAY ON ERROR,
         opts jsonb PATH '$.lines[0].options' EMPTY OBJECT ON EMPTY)) jt
WHERE d.kind = 'order' AND d.id BETWEEN 15 AND 27
ORDER BY d.id;

--@ error 22P02
SELECT jt.* FROM docs d,
     JSON_TABLE(d.docb, '$' COLUMNS (prio int PATH '$.priority' ERROR ON ERROR)) jt
WHERE d.id BETWEEN 15 AND 27;

--@ error 22035
SELECT jt.* FROM docs d,
     JSON_TABLE(d.docb, '$' COLUMNS (email text PATH '$.customer.email' ERROR ON EMPTY)) jt
WHERE d.id BETWEEN 1 AND 9;

-- Table-level ON ERROR.
--@ error 2203A
SELECT * FROM JSON_TABLE(jsonb '1', 'strict $.a' COLUMNS (a int) ERROR ON ERROR);

SELECT * FROM JSON_TABLE(jsonb '1', 'strict $.a' COLUMNS (a int) EMPTY ON ERROR);

SELECT * FROM JSON_TABLE(jsonb '1', 'strict $.a' COLUMNS (a int) EMPTY ARRAY ON ERROR);

SELECT * FROM JSON_TABLE(jsonb '1', 'lax $.a' COLUMNS (a int) ERROR ON ERROR);

-- A column's own default (NULL ON ERROR) wins over the table's ERROR ON ERROR.
SELECT * FROM JSON_TABLE(jsonb '{"a": "x"}', '$' COLUMNS (a int PATH '$.a') ERROR ON ERROR);

-- PASSING, path names, and the sum of order lines per status.
SELECT d.docb ->> 'status' AS status, count(*) AS lines, sum(jt.qty) AS qty, sum(jt.qty * jt.price) AS amount
FROM docs d,
     JSON_TABLE(d.docb, '$.lines[*] ? (@.qty >= $minq && @.price < $maxp)' AS big_lines
                PASSING 3 AS minq, 250 AS maxp
                COLUMNS (sku text, qty int, price numeric)) jt
WHERE d.kind = 'order'
GROUP BY 1 ORDER BY 1;

SELECT jt.sku, sum(jt.qty) AS units, count(DISTINCT d.id) AS orders, min(jt.price), max(jt.price)
FROM docs d,
     JSON_TABLE(d.docb, '$' AS root COLUMNS (
         NESTED PATH '$.lines[*]' AS lines COLUMNS (sku text, qty int, price numeric))) jt
WHERE d.kind = 'order' AND jt.sku IS NOT NULL
GROUP BY jt.sku ORDER BY units DESC, jt.sku LIMIT 12;

-- Several levels of nesting on one document.
SELECT jt.*
FROM JSON_TABLE(
  jsonb '{"region": "north", "stores": [
           {"name": "A", "staff": [{"who": "ann", "shifts": [1, 2]}, {"who": "bob", "shifts": []}],
            "stock": [{"sku": "x", "n": 3}]},
           {"name": "B", "staff": [], "stock": [{"sku": "y", "n": 0}, {"sku": "z", "n": 7}]},
           {"name": "C"}]}',
  '$' COLUMNS (
    region text,
    NESTED PATH '$.stores[*]' COLUMNS (
      store_no FOR ORDINALITY,
      store text PATH '$.name',
      NESTED PATH '$.staff[*]' COLUMNS (
        who text,
        NESTED PATH '$.shifts[*]' COLUMNS (shift int PATH '$')),
      NESTED PATH '$.stock[*]' COLUMNS (sku text, n int)))) jt;

-- A lateral join of JSON_TABLE to the documents, and to itself: customers
-- and the orders of the same customer number.
SELECT c.cid, c.name, c.city, o.order_id, o.status
FROM docs cd,
     JSON_TABLE(cd.docb, '$' COLUMNS (cid int PATH '$.customer_id', name text, city text PATH '$.address.city')) c
     JOIN (SELECT jo.* FROM docs od,
                  JSON_TABLE(od.docb, '$' COLUMNS (cust int PATH '$.customer.id', order_id int, status text)) jo
           WHERE od.kind = 'order') o ON o.cust = c.cid
WHERE cd.kind = 'customer' AND c.cid BETWEEN 3 AND 6
ORDER BY c.cid, o.order_id;

SELECT a.sku, a.order_id AS first_order, b.order_id AS later_order
FROM (SELECT jt.* FROM docs d, JSON_TABLE(d.docb, '$' COLUMNS (order_id int,
          NESTED PATH '$.lines[*]' COLUMNS (sku text))) jt WHERE d.id <= 20) a
JOIN (SELECT jt.* FROM docs d, JSON_TABLE(d.docb, '$' COLUMNS (order_id int,
          NESTED PATH '$.lines[*]' COLUMNS (sku text))) jt WHERE d.id <= 20) b
  ON a.sku = b.sku AND a.order_id < b.order_id
ORDER BY a.sku, a.order_id, b.order_id;

-- JSON_TABLE over json and text, types of columns, conversion errors.
SELECT jt.* FROM docs d,
     JSON_TABLE(d.doc, '$' COLUMNS (
         d date, t time, ts timestamp, tstz timestamptz PATH '$.tstz', ttz timetz,
         bad date, odd text, odd_date date PATH '$.odd' DEFAULT '2000-01-01' ON ERROR)) jt
WHERE d.id = 311;

SELECT jt.* FROM JSON_TABLE('[{"a": 1, "b": "x"}, {"a": "2", "b": null}, {"a": 3.7}, {}]'::text, '$[*]'
                            COLUMNS (n FOR ORDINALITY, a int, a_num numeric PATH '$.a', b text,
                                     b_json json PATH '$.b', b_exists bool EXISTS PATH '$.b')) jt;

--@ error 42712
SELECT * FROM JSON_TABLE(jsonb '[1]', '$[*]' COLUMNS (a int PATH '$', a text PATH '$'));

--@ error 42712
SELECT * FROM JSON_TABLE(jsonb '[1]', '$[*]' AS p COLUMNS (a int PATH '$', NESTED PATH '$' AS p COLUMNS (b int PATH '$')));

--@ error 0A000
SELECT * FROM docs d, JSON_TABLE(d.docb, d.kind COLUMNS (a int)) jt;

--@ error 42601
SELECT * FROM JSON_TABLE(jsonb '[1]', '$[*]' COLUMNS (a int EXISTS PATH '$' WITH WRAPPER));

--@ error 42601
SELECT * FROM JSON_TABLE(jsonb '[1]', '$[*]' COLUMNS (a int PATH '$ ?? x'));

-- In a view: deparsed, and planned.
CREATE VIEW order_lines AS
SELECT d.id, jt.*
FROM docs d,
     JSON_TABLE(d.docb, '$' AS o PASSING 2 AS minq COLUMNS (
         order_id int PATH '$.order_id',
         placed date PATH '$.placed' NULL ON ERROR,
         status text PATH '$.status' DEFAULT 'unknown' ON EMPTY,
         has_email bool EXISTS PATH '$.customer.email' FALSE ON ERROR,
         lines_json jsonb FORMAT JSON PATH '$.lines' WITH CONDITIONAL WRAPPER KEEP QUOTES,
         NESTED PATH '$.lines[*] ? (@.qty >= $minq)' AS l COLUMNS (
             ln FOR ORDINALITY,
             sku varchar(10) PATH '$.sku' OMIT QUOTES,
             qty int PATH '$.qty' DEFAULT 0 ON EMPTY DEFAULT -1 ON ERROR,
             NESTED PATH '$.tags[*]' AS t COLUMNS (tag text PATH '$')))
     EMPTY ON ERROR) jt
WHERE d.kind = 'order';

SELECT pg_get_viewdef('order_lines'::regclass, true);

SELECT id, order_id, placed, status, has_email, ln, sku, qty, tag
FROM order_lines WHERE id BETWEEN 100 AND 106
ORDER BY id, ln NULLS FIRST, tag NULLS FIRST;

EXPLAIN (VERBOSE, COSTS OFF) SELECT sku, sum(qty) FROM order_lines WHERE status = 'paid' GROUP BY sku;

EXPLAIN SELECT sku, sum(qty) FROM order_lines WHERE status = 'paid' GROUP BY sku;

SELECT sku, sum(qty), count(tag) FROM order_lines WHERE status = 'paid' GROUP BY sku ORDER BY sku LIMIT 8;

--------------------------------------------------------------------------
-- Constructors
--------------------------------------------------------------------------

SELECT JSON_OBJECT('a' VALUE 1, 'b': 'x', 'c' VALUE NULL, 'd': true, 'e': 1.5e3),
       JSON_OBJECT('a': 1, 'c': NULL ABSENT ON NULL),
       JSON_OBJECT('a': 1, 'c': NULL NULL ON NULL RETURNING jsonb),
       JSON_OBJECT('j': '{"x": [1, 2]}' FORMAT JSON, 't': '{"x": [1, 2]}'),
       JSON_OBJECT(1: 2, 2.5: 'x', true: false),
       JSON_OBJECT(),
       JSON_OBJECT(RETURNING jsonb),
       JSON_OBJECT('a': 1 RETURNING text),
       JSON_OBJECT('a': 1 RETURNING bytea FORMAT JSON ENCODING UTF8);

SELECT JSON_OBJECT('a': 1, 'a': 2), JSON_OBJECT('a': 1, 'a': 2 RETURNING jsonb),
       JSON_OBJECT('a': 1, 'a': 2 WITHOUT UNIQUE KEYS);

--@ error 22030
SELECT JSON_OBJECT('a': 1, 'b': 2, 'a': 3 WITH UNIQUE KEYS);

--@ error 22030
SELECT JSON_OBJECT('a': 1, 'a': 2 WITH UNIQUE KEYS RETURNING jsonb);

--@ error 22004
SELECT JSON_OBJECT(NULL: 1);

--@ error 22023
SELECT JSON_OBJECT(ARRAY[1]: 1);

--@ error 42846
SELECT JSON_OBJECT('a': 1 RETURNING int);

SELECT id, JSON_OBJECT('id': id, 'status': docb ->> 'status', 'nlines': jsonb_array_length(docb -> 'lines'),
                       'email': docb #>> '{customer,email}', 'lines': docb -> 'lines'
                       ABSENT ON NULL RETURNING jsonb)
FROM docs WHERE kind = 'order' AND id BETWEEN 1 AND 6 ORDER BY id;

SELECT JSON_ARRAY(1, 'a', NULL, true, 2.5, json '{"x": 1}', jsonb '[2]'),
       JSON_ARRAY(1, NULL, 3 NULL ON NULL),
       JSON_ARRAY(1, NULL, 3 ABSENT ON NULL RETURNING jsonb),
       JSON_ARRAY('[1]' FORMAT JSON, '[1]'),
       JSON_ARRAY(),
       JSON_ARRAY(RETURNING text);

SELECT JSON_ARRAY(SELECT jsonb_array_elements(docb -> 'lines') ->> 'sku' FROM docs WHERE id = 4),
       JSON_ARRAY(SELECT id FROM docs WHERE kind = 'odd' AND id < 306 ORDER BY id DESC RETURNING jsonb),
       JSON_ARRAY(SELECT NULL::int UNION ALL SELECT 1),
       JSON_ARRAY(SELECT 1 WHERE false);

--@ error 42601
SELECT JSON_ARRAY(SELECT id, kind FROM docs WHERE id = 1);

--@ error 42601
SELECT JSON_ARRAY(SELECT id FROM docs WHERE id = 1 NULL ON NULL);

SELECT docb #>> '{customer,id}' AS cust,
       JSON_OBJECTAGG(docb ->> 'order_id' : docb ->> 'status') AS by_order,
       JSON_ARRAYAGG(docb -> 'order_id' ORDER BY docb ->> 'placed' DESC) AS ids,
       JSON_ARRAYAGG(docb #> '{customer,email}' ORDER BY id NULL ON NULL) AS emails,
       JSON_ARRAYAGG(docb #> '{customer,email}' ORDER BY id) AS emails_absent,
       JSON_OBJECTAGG((docb ->> 'status') VALUE id ABSENT ON NULL RETURNING jsonb) AS last_per_status
FROM (SELECT * FROM docs WHERE kind = 'order' AND (docb #>> '{customer,id}')::int IN (1, 2, 3) ORDER BY id) d
GROUP BY 1 ORDER BY 1;

SELECT docb ->> 'status' AS status,
       JSON_ARRAYAGG(id ORDER BY id) FILTER (WHERE id % 10 = 0) AS tens,
       JSON_OBJECTAGG(id: docb -> 'total') FILTER (WHERE id < 30) AS totals,
       JSON_ARRAYAGG(docb ->> 'priority' ORDER BY docb ->> 'priority' DESC, id RETURNING jsonb) AS prios
FROM (SELECT * FROM docs WHERE kind = 'order' ORDER BY id) d GROUP BY 1 ORDER BY 1;

--@ error 42601
SELECT JSON_OBJECTAGG(k : v ORDER BY v) FROM (VALUES ('a', 1)) t(k, v);

--@ error 22030
SELECT JSON_OBJECTAGG(docb ->> 'status' : id WITH UNIQUE KEYS) FROM docs WHERE kind = 'order';

--@ error 22030
SELECT JSON_OBJECTAGG(docb ->> 'status' : id WITH UNIQUE KEYS RETURNING jsonb) FROM docs WHERE kind = 'order';

--@ error 22004
SELECT JSON_OBJECTAGG(docb ->> 'missing' : id) FROM docs WHERE kind = 'order';

SELECT JSON_OBJECTAGG(k: v WITH UNIQUE KEYS), JSON_OBJECTAGG(k: v ABSENT ON NULL WITH UNIQUE KEYS RETURNING jsonb)
FROM (VALUES ('a', 1), ('b', NULL), ('c', 3)) t(k, v);

-- As window aggregates.
--@ error 0A000
SELECT JSON_ARRAYAGG(id ORDER BY id) OVER () FROM docs WHERE id < 3;

SELECT id,
       JSON_ARRAYAGG(docb -> 'order_id') OVER (ORDER BY id ROWS BETWEEN 2 PRECEDING AND CURRENT ROW) AS last3,
       JSON_OBJECTAGG(docb ->> 'status' : id) OVER (PARTITION BY docb ->> 'status' ORDER BY id
                                                    ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING) AS same_status,
       JSON_ARRAYAGG(id RETURNING jsonb) OVER w AS running
FROM docs WHERE kind = 'order' AND id <= 12
WINDOW w AS (ORDER BY id ROWS UNBOUNDED PRECEDING)
ORDER BY id;

-- JSON(), JSON_SCALAR(), JSON_SERIALIZE().
SELECT JSON('{"a": 1, "a": 2}'), JSON('  [1, 2]  '), JSON('"s"'::bytea FORMAT JSON ENCODING UTF8),
       JSON('{"a": 1}' WITHOUT UNIQUE KEYS), JSON(NULL::text), JSON(json '{"x": null}'), JSON(jsonb '{"x": null}');

--@ error 22030
SELECT JSON('{"a": 1, "b": {"c": 1, "c": 2}}' WITH UNIQUE KEYS);

--@ error 22P02
SELECT JSON('{"a": 1,}');

--@ error 42846
SELECT JSON(123);

SELECT JSON_SCALAR(1.5), JSON_SCALAR(-0.0::numeric), JSON_SCALAR('text "q"'), JSON_SCALAR(true),
       JSON_SCALAR(1e300::float8), JSON_SCALAR('NaN'::float8), JSON_SCALAR('Infinity'::numeric),
       JSON_SCALAR(timestamp '2024-02-29 12:34:56.5'), JSON_SCALAR(timestamptz '2024-02-29 12:34:56+05'),
       JSON_SCALAR(date '2024-02-29'), JSON_SCALAR(NULL::int), JSON_SCALAR(json '[1]'), JSON_SCALAR(jsonb '{"a": 1}'),
       JSON_SCALAR(int4range(1, 5)), JSON_SCALAR(B'1010');

-- On 19.0 JSON_SERIALIZE of a jsonb value yields jsonb's binary form as
-- text, which reads as the bytes before its first zero byte.
SELECT JSON_SERIALIZE(json '{"a": 1,  "b": [ 1 ]}'), JSON_SERIALIZE(jsonb '{"b": [1], "a": 1}' RETURNING text),
       JSON_SERIALIZE('{"x": "é"}' RETURNING bytea), JSON_SERIALIZE('{"x": "é"}' FORMAT JSON RETURNING bytea FORMAT JSON ENCODING UTF8),
       JSON_SERIALIZE(docb -> 'customer' RETURNING varchar(20)), JSON_SERIALIZE(NULL::jsonb)
FROM docs WHERE id = 1;

--@ error 42804
SELECT JSON_SERIALIZE('{"a": 1}' RETURNING int);

--@ error 22P02
SELECT JSON_SERIALIZE('{"a": 1' RETURNING text);

--------------------------------------------------------------------------
-- IS JSON
--------------------------------------------------------------------------

CREATE TABLE js_input (id int PRIMARY KEY, t text, b bytea, j json, jb jsonb);

INSERT INTO js_input (id, t) VALUES
 (1, '{}'), (2, '[]'), (3, '1'), (4, '"s"'), (5, 'null'), (6, 'true'), (7, '{"a": 1, "a": 2}'),
 (8, '[{"a": 1, "a": 2}]'), (9, '{"a": {"b": 1, "b": 2}}'), (10, '{"a": 1, "b": 2}'), (11, ''), (12, '   '),
 (13, '{'), (14, '[1,]'), (15, 'nul'), (16, '"\u0000"'), (17, '"\ud800"'), (18, '1e999999'), (19, '"é"'),
 (20, NULL), (21, ' [ 1 , { "x" : [ ] } ] ');

UPDATE js_input SET b = convert_to(t, 'UTF8'),
                    j = CASE WHEN t IS JSON THEN t::json END,
                    jb = CASE WHEN t IS JSON AND t NOT IN ('"\u0000"', '"\ud800"', '1e999999') THEN t::jsonb END;

SELECT id, t, t IS JSON AS js, t IS JSON VALUE AS val, t IS JSON SCALAR AS sc, t IS JSON ARRAY AS arr,
       t IS JSON OBJECT AS obj, t IS JSON WITH UNIQUE KEYS AS uniq, t IS JSON OBJECT WITHOUT UNIQUE KEYS AS obj_nu,
       t IS NOT JSON AS notjs, t IS NOT JSON ARRAY AS notarr
FROM js_input ORDER BY id;

SELECT id, b IS JSON, b IS JSON OBJECT WITH UNIQUE KEYS, j IS JSON SCALAR, j IS JSON WITH UNIQUE KEYS,
       jb IS JSON ARRAY, jb IS JSON WITH UNIQUE KEYS
FROM js_input ORDER BY id;

SELECT kind, count(*) FILTER (WHERE doc IS JSON OBJECT) AS objects, count(*) FILTER (WHERE doc IS JSON WITH UNIQUE KEYS) AS uniq,
       count(*) FILTER (WHERE docb IS JSON SCALAR) AS scalars, count(*) FILTER (WHERE doc::text IS JSON ARRAY) AS arrays
FROM docs GROUP BY kind ORDER BY kind;

--@ error 42804
SELECT 1 IS JSON;

CREATE DOMAIN json_array_text AS text CHECK (VALUE IS JSON ARRAY);

CREATE TABLE payloads (
    id      int PRIMARY KEY,
    body    text CHECK (body IS JSON OBJECT WITH UNIQUE KEYS),
    items   json_array_text,
    raw     bytea CONSTRAINT raw_is_json CHECK (raw IS JSON)
);

INSERT INTO payloads VALUES (1, '{"a": 1}', '[1, 2]', '"x"'), (2, '{"a": {"b": [1, {"b": 2}]}}', '[]', '{}');

--@ error 23514
INSERT INTO payloads VALUES (3, '{"a": 1, "a": 2}', '[]', '1');

--@ error 23514
INSERT INTO payloads VALUES (4, '{"a": 1}', '{"not": "array"}', '1');

--@ error 23514
INSERT INTO payloads VALUES (5, '{"a": 1}', '[]', '\x5b');

--@ error 22021
INSERT INTO payloads VALUES (5, '{"a": 1}', '[]', '\xff');

--@ error 23514
UPDATE payloads SET body = '[1]' WHERE id = 1;

SELECT conname, pg_get_constraintdef(oid) FROM pg_constraint
WHERE conrelid = 'payloads'::regclass OR contypid = 'json_array_text'::regtype ORDER BY conname;

SELECT * FROM payloads ORDER BY id;

--------------------------------------------------------------------------
-- jsonpath
--------------------------------------------------------------------------

-- Strict and lax on the same data.
SELECT id, jsonb_path_query_array(docb, 'lax $.lines.sku') AS lax_skus,
       jsonb_path_query_array(docb, 'strict $.lines.sku', silent => true) AS strict_skus,
       jsonb_path_query_array(docb, 'lax $.customer[*].name') AS lax_name,
       jsonb_path_query_array(docb, 'strict $.lines[*].tags[*]') AS tags,
       jsonb_path_query_array(docb, 'lax $.lines.tags') AS lax_tags
FROM docs WHERE kind = 'order' AND id BETWEEN 2 AND 4 ORDER BY id;

--@ error 2203A
SELECT jsonb_path_query(docb, 'strict $.lines.sku') FROM docs WHERE id = 3;

--@ error 2203A
SELECT jsonb_path_query(docb, 'strict $.customer.email') FROM docs WHERE id = 3;

--@ error 22033
SELECT jsonb_path_query(docb, 'strict $.lines[9]') FROM docs WHERE id = 3;

--@ error 22039
SELECT jsonb_path_query(docb, 'strict $.status[*]') FROM docs WHERE id = 3;

SELECT jsonb_path_query_array(docb, 'lax $.lines[9]'), jsonb_path_query_array(docb, 'lax $.status[*]'),
       jsonb_path_query_array(docb, 'lax $.status[0]'), jsonb_path_query_array(docb, 'lax $.status.*')
FROM docs WHERE id = 3;

-- Filters with && || ! and exists(), like_regex, starts with, is unknown.
SELECT id, jsonb_path_query_array(docb, '$.lines[*] ? (@.qty > 2 && (@.price < 100 || !(@.sku starts with "SKU-01"))).line') AS f1,
       jsonb_path_query_array(docb, '$.lines[*] ? (exists(@.options.color)).sku') AS has_color,
       jsonb_path_query_array(docb, '$.lines[*] ? (!exists(@.tags[*] ? (@ == "gift"))).line') AS no_gift,
       jsonb_path_query_array(docb, '$.lines[*].sku ? (@ like_regex "^sku-0[0-2]" flag "i")') AS rx_i,
       jsonb_path_query_array(docb, '$.lines[*].sku ? (@ like_regex "^SKU-0[0-2]")') AS rx
FROM docs WHERE kind = 'order' AND id BETWEEN 1 AND 14 ORDER BY id;

SELECT jsonb_path_query_array(docb, '$.mixed[*] ? (@ > 2)') AS gt2,
       jsonb_path_query_array(docb, '$.mixed[*] ? ((@ > 2) is unknown)') AS unknown,
       jsonb_path_query_array(docb, '$.mixed[*] ? (@ == "2" || @ == 1)') AS eq,
       jsonb_path_query_array(docb, '$.mixed[*] ? (@ != null)') AS not_null,
       jsonb_path_query_array(docb, '$.mixed[*] ? (@.type() == "string" && @ starts with "2")') AS starts,
       jsonb_path_query_array(docb, '$.mixed[*] ? (@ like_regex "^X$" flag "i")') AS rx
FROM docs WHERE id = 314;

SELECT jsonb_path_query_array('["ab\ncd", "AB", "a.c", "a+c", "abc"]', '$[*] ? (@ like_regex "^cd" flag "m")') AS m,
       jsonb_path_query_array('["ab\ncd", "AB", "a.c", "a+c", "abc"]', '$[*] ? (@ like_regex "b.c" flag "s")') AS s,
       jsonb_path_query_array('["ab\ncd", "AB", "a.c", "a+c", "abc"]', '$[*] ? (@ like_regex "a.c" flag "q")') AS q,
       jsonb_path_query_array('["ab\ncd", "AB", "a.c", "a+c", "abc"]', '$[*] ? (@ like_regex "A.C" flag "iq")') AS iq;

--@ error 0A000
SELECT jsonb_path_query_array('["a c"]', '$[*] ? (@ like_regex "a c" flag "x")');

-- Arithmetic.
SELECT jsonb_path_query_array(docb, '$.lines[0].qty * 2 + 1') AS q,
       jsonb_path_query_array(docb, '$.lines[1].price % 7') AS m,
       jsonb_path_query_array(docb, '-$.lines[*].qty') AS neg,
       jsonb_path_query(docb, '$.total / $.lines.size()') AS avg,
       jsonb_path_query(docb, '$.order_id - 1000 - $.lines[0].line') AS diff
FROM docs WHERE id = 4;

--@ error 22012
SELECT jsonb_path_query(docb, '$.total / 0') FROM docs WHERE id = 4;

--@ error 22038
SELECT jsonb_path_query(docb, '$.status + 1') FROM docs WHERE id = 4;

--@ error 22038
SELECT jsonb_path_query(docb, '$.lines[*].qty + 1') FROM docs WHERE id = 4;

--@ error 22038
SELECT jsonb_path_query(docb, '2 * $.lines[*].qty') FROM docs WHERE id = 4;

--@ error 2203B
SELECT jsonb_path_query(docb, '-$.status') FROM docs WHERE id = 4;

SELECT jsonb_path_query(docb, '$.n[0] * 10') FROM docs WHERE id = 308;

-- Item methods.
SELECT jsonb_path_query_array(docb, '$.mixed[*].type()') AS types,
       jsonb_path_query_array(docb, '$.mixed[*].size()') AS sizes,
       jsonb_path_query_array(docb, '$.mixed[*] ? (@.type() == "number").abs()') AS abs,
       jsonb_path_query_array(docb, '$.mixed[*] ? (@.type() == "number").ceiling()') AS ceil,
       jsonb_path_query_array(docb, '$.mixed[*] ? (@.type() == "number").floor()') AS floor,
       jsonb_path_query_array(docb, '$.mixed[7].keyvalue()') AS kv
FROM docs WHERE id = 314;

SELECT jsonb_path_query_array(docb, '$.n[*].double()', silent => true) AS doubles,
       jsonb_path_query_array(docb, '$.n[*].type()') AS types,
       jsonb_path_query_array(docb, '$.n[0 to 2].abs().floor()') AS fl,
       jsonb_path_query_array(docb, '$.n[6].decimal(40, 3)') AS dec,
       jsonb_path_query_array(docb, '$.n[6].number()') AS num,
       jsonb_path_query_array(docb, '$.n[6].string()') AS str
FROM docs WHERE id = 308;

--@ error 22036
SELECT jsonb_path_query(docb, '$.n[5].double()') FROM docs WHERE id = 308;

--@ error 22036
SELECT jsonb_path_query(docb, '$.n[6].bigint()') FROM docs WHERE id = 308;

--@ error 22036
SELECT jsonb_path_query(docb, '$.n[6].decimal(5, 2)') FROM docs WHERE id = 308;

--@ error 22036
SELECT jsonb_path_query(docb, '$.n[0].integer()') FROM docs WHERE id = 308;

SELECT jsonb_path_query('["12", 12.7, "-3", true, "1e3", "007", " 42 "]', '$[*].integer()', silent => true);

SELECT jsonb_path_query_array('[1, 0, "true", "f", "yes", "off", true, "1"]', '$[*].boolean()'),
       jsonb_path_query_array('["12", 12.7, "-3", -2.5, "1e3"]', '$[*].bigint()', silent => true),
       jsonb_path_query_array('["12.345", 12.7, -3, "1e3", "NaN"]', '$[*].decimal(5, 1)', silent => true),
       jsonb_path_query_array('["12.345", 12.7, -3, "1e3"]', '$[*].number()'),
       jsonb_path_query_array('[1.50, "x", true, null, {"a": 1}]', '$[*].string()', silent => true);

--@ error 22036
SELECT jsonb_path_query('"maybe"', '$.boolean()');

--@ error 22036
SELECT jsonb_path_query('{"a": [1]}', '$.string()');

--@ error 22036
SELECT jsonb_path_query('"inf"', '$.number()');

--@ error 22036
SELECT jsonb_path_query('{"a": 1}', '$.abs()');

--@ error 2203C
SELECT jsonb_path_query('[1, [2]]', 'strict $.size().keyvalue()');

-- String methods.
SELECT jsonb_path_query_array(docb, '$.customer.name.upper()') AS up,
       jsonb_path_query_array(docb, '$.customer.name.lower().replace("customer", "c")') AS rep,
       jsonb_path_query_array(docb, '$.lines[*].sku.split_part("-", 2).ltrim("0")') AS num,
       jsonb_path_query_array(docb, '$.status.initcap()') AS init,
       jsonb_path_query_array(docb, '$.customer.email.btrim("c").rtrim(".mo")') AS trims
FROM docs WHERE id = 4;

--@ error 22023
SELECT jsonb_path_query('42', '$.upper()');

-- Dates and times.
SELECT jsonb_path_query_array(docb, '$.d.datetime()') AS d,
       jsonb_path_query_array(docb, '$.t.datetime()') AS t,
       jsonb_path_query_array(docb, '$.ts.datetime()') AS ts,
       jsonb_path_query_array(docb, '$.tstz.datetime()') AS tstz,
       jsonb_path_query_array(docb, '$.ttz.datetime()') AS ttz,
       jsonb_path_query_array(docb, '$.odd.datetime("DD/MM/YYYY HH24.MI")') AS tmpl,
       jsonb_path_query_array(docb, '$.d.datetime("YYYY-MM-DD").type()') AS typ,
       jsonb_path_query_array(docb, '$.ts.datetime().type()') AS typ2,
       jsonb_path_query_array(docb, '$.tstz.datetime().type()') AS typ3
FROM docs WHERE id = 311;

SELECT jsonb_path_query_array(docb, '$.d.date()') AS d, jsonb_path_query_array(docb, '$.t.time()') AS t,
       jsonb_path_query_array(docb, '$.t.time(1)') AS t1, jsonb_path_query_array(docb, '$.ttz.time_tz()') AS ttz,
       jsonb_path_query_array(docb, '$.ts.timestamp()') AS ts, jsonb_path_query_array(docb, '$.ts.timestamp(0)') AS ts0,
       jsonb_path_query_array(docb, '$.tstz.timestamp_tz()') AS tstz, jsonb_path_query_array(docb, '$.ts.date()') AS ts_date
FROM docs WHERE id = 311;

SELECT id, jsonb_path_query(docb, '$.placed_at.datetime()') AS at, jsonb_path_query(docb, '$.placed_at.datetime().type()') AS typ,
       jsonb_path_query(docb, '$.placed.datetime("YYYY-MM-DD")') AS placed
FROM docs WHERE id BETWEEN 1 AND 8 ORDER BY id;

--@ error 22031
SELECT jsonb_path_query(docb, '$.bad.datetime()') FROM docs WHERE id = 311;

--@ error 22031
SELECT jsonb_path_query(docb, '$.odd.datetime()') FROM docs WHERE id = 311;

--@ error 22007
SELECT jsonb_path_query(docb, '$.d.datetime("HH24:MI")') FROM docs WHERE id = 311;

--@ error 0A000
SELECT jsonb_path_query(docb, '$.tstz.timestamp()') FROM docs WHERE id = 311;

--@ error 22031
SELECT jsonb_path_query(docb, '$.d.time()') FROM docs WHERE id = 311;

--@ error 42601
SELECT jsonb_path_query(docb, '$.d.datetime(1)') FROM docs WHERE id = 311;

-- Comparisons that depend on the time zone need the _tz variants.
--@ error 0A000
SELECT jsonb_path_query(docb, '$ ? (@.ts.datetime() < @.tstz.datetime())') FROM docs WHERE id = 311;

--@ error 0A000
SELECT jsonb_path_exists(docb, '$.d ? (@.datetime() < "2024-02-29T00:00:00+05".datetime())') FROM docs WHERE id = 311;

SELECT jsonb_path_query_array_tz(docb, '$ ? (@.ts.datetime() > @.tstz.datetime()).ts'),
       jsonb_path_exists_tz(docb, '$.d ? (@.datetime() < "2024-02-29T00:00:00+05".datetime())'),
       jsonb_path_match_tz(docb, '$.ttz.datetime() > $.t.datetime()'),
       jsonb_path_query_array_tz(docb, '$.ts.timestamp_tz()'),
       jsonb_path_query_first_tz(docb, '$.tstz.timestamp()')
FROM docs WHERE id = 311;

SET timezone = 'America/Sao_Paulo';

SELECT jsonb_path_query_tz(docb, '$.ts.timestamp_tz()'), jsonb_path_query_tz(docb, '$.tstz.timestamp()'),
       jsonb_path_query_tz(docb, '$.d.timestamp_tz()'), jsonb_path_query_tz(docb, '$.t.time_tz()'),
       jsonb_path_exists_tz(docb, '$ ? (@.ts.datetime() == @.tstz.datetime())')
FROM docs WHERE id = 311;

RESET timezone;

-- Recursive descent with levels, subscripts with last, ranges and lists.
SELECT jsonb_path_query_array(docb, '$.**{0}') = jsonb_build_array(docb) AS lvl0,
       jsonb_path_query_array(docb, '$.**{1}') AS lvl1,
       jsonb_path_query_array(docb, '$.**{2 to 3}') AS lvl23,
       jsonb_path_query_array(docb, 'strict $.**{3 to last}') AS lvl3_last,
       jsonb_path_query_array(docb, '$.** ? (@.type() == "array" && @.size() == 0)') AS empty_arrays,
       jsonb_path_query_array(docb, 'strict $.**.v') AS vs
FROM docs WHERE id = 314;

SELECT jsonb_path_query_array(docb, '$.**{last}') AS bottom, jsonb_path_query_array(docb, 'lax $.**{100 to last}') AS deep,
       jsonb_path_query_array(docb, '$.**{119}.type()') AS l119
FROM docs WHERE id = 316;

SELECT jsonb_path_query_array(docb, 'strict $.**.a ? (@.type() == "number")') AS leaf,
       jsonb_path_query_array(docb, '$.**{58 to last}') AS last_levels
FROM docs WHERE id = 317;

SELECT jsonb_path_query_array(docb, '$.arr[last]') AS last, jsonb_path_query_array(docb, '$.arr[1 to last]') AS tail,
       jsonb_path_query_array(docb, '$.arr[last - 1]') AS penult, jsonb_path_query_array(docb, '$.arr[0, 2 to 3, last]') AS list,
       jsonb_path_query_array(docb, '$.arr[last to 0]') AS backwards, jsonb_path_query_array(docb, 'lax $.arr[4 to 10]') AS lax_range,
       jsonb_path_query_array(docb, '$.arr[$.arr.size() - 2]') AS computed, jsonb_path_query_array(docb, '$.arr[1.7]') AS trunc
FROM docs WHERE id = 313;

--@ error 22033
SELECT jsonb_path_query(docb, 'strict $.arr[4 to 10]') FROM docs WHERE id = 313;

--@ error 22033
SELECT jsonb_path_query(docb, '$.arr["x"]') FROM docs WHERE id = 313;

--@ error 2203A
SELECT jsonb_path_query(docb, 'strict $.arr[0].x') FROM docs WHERE id = 313;

-- Variables through vars and the silent argument.
SELECT id, jsonb_path_query_array(docb, '$.lines[*] ? (@.price > $p && @.tags[*] == $tag).sku', '{"p": 150, "tag": "gift"}') AS v,
       jsonb_path_query_first(docb, '$.lines[*] ? (@.qty == $q).line', jsonb_build_object('q', (id + 1) % 6 + 1)) AS first_q,
       jsonb_path_exists(docb, '$.customer ? (@.id == $c.id)', '{"c": {"id": 5}}') AS cust5,
       jsonb_path_match(docb, '$.order_id > $min', '{"min": 1040}') AS late
FROM docs WHERE kind = 'order' AND id BETWEEN 35 AND 43 ORDER BY id;

--@ error 42704
SELECT jsonb_path_query(docb, '$.lines[*] ? (@.qty == $q)') FROM docs WHERE id = 141;

--@ error 22023
SELECT jsonb_path_query(docb, '$.lines[*] ? (@.qty == $q)', '[1]') FROM docs WHERE id = 141;

-- silent does not cover a missing variable.
--@ error 42704
SELECT jsonb_path_query_array(docb, '$.lines[*] ? (@.qty == $q)', '{}', silent => true) FROM docs WHERE id = 141;

SELECT jsonb_path_query_array(docb, 'strict $.lines[*].sku.x', silent => true),
       jsonb_path_query_array(docb, 'strict $.nothing', silent => true),
       jsonb_path_match(docb, '$.lines', silent => true),
       jsonb_path_exists(docb, 'strict $.nothing', silent => true) IS NULL
FROM docs WHERE id = 141;

--@ error 2203A
SELECT jsonb_path_exists(docb, 'strict $.nothing', silent => false) FROM docs WHERE id = 140;

--@ error 22038
SELECT jsonb_path_match(docb, '$.lines') FROM docs WHERE id = 140;

-- jsonpath text: parsing, printing, numeric literals, syntax errors.
SELECT p, p::jsonpath, p::jsonpath::text = p AS same
FROM (VALUES ('$'), ('strict $.a[*] ? (@.b > 1 && !(@.c like_regex "x" flag "ims"))'),
             ('lax $.**{2 to last}.x'), ('$."a b"."c\"d".e'), ('$[last - 1, 0 to 2]'),
             ('$.a.datetime("HH24:MI").type()'), ('-$.a + +$.b * 3 % 2 / 1'),
             ('$ ? (exists(@.x) || (@.y == 1) is unknown || @.z starts with "q")'),
             ('$.decimal(10, 2).number().string().bigint().integer().boolean()'),
             ('$.timestamp_tz(3).time_tz(2).time().date().timestamp()'),
             ('0x1F + 0o17 + 0b101 + 1_000_000 + 1.5e-3 + .5 + 5.'),
             ('$var.a[$i]'), ('last'), ('$.keyvalue().key'), ('$.*[*].**')) v(p)
WHERE p <> 'last';

--@ error 42601
SELECT '$.a['::jsonpath;

--@ error 42601
SELECT '$ ? (@.a = 1)'::jsonpath;

--@ error 42601
SELECT '@.a'::jsonpath;

--@ error 42601
SELECT 'last'::jsonpath;

--@ error 42601
SELECT '$.a.decimal(1, 2, 3)'::jsonpath;

--@ error 42601
SELECT '$ ? (@ like_regex "x" flag "z")'::jsonpath;

--@ error 42601
SELECT '$.a.datetime(1)'::jsonpath;

--@ error 42601
SELECT '1a'::jsonpath;

--@ error 42601
SELECT '0x'::jsonpath;

--@ error 42601
SELECT '$."unterminated'::jsonpath;

--@ error 42601
SELECT '$ ? (@.y is unknown)'::jsonpath;

SELECT '$.decimal(2147483648)'::jsonpath;

--@ error 22036
SELECT jsonb_path_query('1', '$.decimal(2147483648)');

--@ error 22023
SELECT jsonb_path_query('1', '$.decimal(1001)');

--@ error 42601
SELECT '$.**{-1}'::jsonpath;

--------------------------------------------------------------------------
-- The older functions on the same data
--------------------------------------------------------------------------

SELECT d.id, e.key, e.value, jsonb_typeof(e.value)
FROM docs d, jsonb_each(d.docb) e WHERE d.id = 6 ORDER BY e.key;

SELECT d.id, e.key, e.value FROM docs d, json_each_text(d.doc) e WHERE d.id IN (307, 312) ORDER BY d.id, e.key, e.value;

CREATE TYPE line_t AS (line int, sku text, qty int, price numeric, tags text[]);
CREATE TYPE order_t AS (order_id int, status text, placed date, total numeric, lines line_t[]);

SELECT id, (json_populate_record(NULL::order_t, doc)).*
FROM docs WHERE kind = 'order' AND id BETWEEN 1 AND 4 ORDER BY id;

SELECT d.id, r.*
FROM docs d, jsonb_to_recordset(d.docb -> 'lines') AS r(line int, sku text, qty int, price numeric, tags jsonb, nope text)
WHERE d.id BETWEEN 1 AND 4 ORDER BY d.id, r.line;

-- The same totals from JSON_TABLE and from jsonb_to_recordset.
SELECT a.id, a.s, b.s, a.s = b.s, (SELECT (docb ->> 'total')::numeric FROM docs WHERE id = a.id) AS stored
FROM (SELECT d.id, sum(jt.qty * jt.price) s FROM docs d, JSON_TABLE(d.docb, '$.lines[*]' COLUMNS (qty int, price numeric)) jt
      WHERE d.kind = 'order' GROUP BY d.id) a
JOIN (SELECT d.id, sum(r.qty * r.price) s FROM docs d, jsonb_to_recordset(d.docb -> 'lines') r(qty int, price numeric)
      WHERE d.kind = 'order' GROUP BY d.id) b USING (id)
WHERE a.id % 25 = 3 ORDER BY a.id;

SELECT count(*) FILTER (WHERE jsonb_path_query_first(docb, '$.lines.size()')::int = jsonb_array_length(docb -> 'lines')) AS same_len,
       count(*) FILTER (WHERE (docb @? '$.customer.email') = (docb #> '{customer,email}' IS NOT NULL)) AS same_email,
       count(*) FILTER (WHERE JSON_VALUE(docb, '$.status') = docb ->> 'status') AS same_status,
       count(*) FILTER (WHERE JSON_QUERY(docb, '$.lines') = docb -> 'lines') AS same_lines,
       count(*)
FROM docs WHERE kind = 'order';

--@ error 22P02
SELECT * FROM json_populate_record(NULL::order_t, '{"order_id": "x"}');

--@ error 22023
SELECT * FROM jsonb_to_recordset('{"a": 1}') AS r(a int);

SELECT jsonb_set(docb, '{customer,email}', '"new@example.com"'), jsonb_set(docb, '{lines,0,qty}', '0', false),
       jsonb_set(docb, '{nope,x}', '1'), jsonb_set_lax(docb, '{phone}', NULL, true, 'delete_key')
FROM docs WHERE id = 1;

SELECT jsonb_insert(docb -> 'lines', '{0}', '{"line": 0}'), jsonb_insert(docb -> 'lines', '{-1}', '"end"', true),
       jsonb_insert(docb, '{lines,0,tags,0}', '"first"')
FROM docs WHERE id = 2;

--@ error 22023
SELECT jsonb_insert(docb, '{status}', '"x"') FROM docs WHERE id = 2;

--@ error 22004
SELECT jsonb_set_lax(docb, '{phone}', NULL, true, 'raise_exception') FROM docs WHERE id = 2;

SELECT jsonb_strip_nulls(docb), jsonb_strip_nulls(docb, true), json_strip_nulls(doc, strip_in_arrays => true)
FROM docs WHERE id = 312;

SELECT jsonb_pretty(docb) FROM docs WHERE id IN (2, 312, 315) ORDER BY id;

SELECT jsonb_object_agg(docb ->> 'order_id', docb -> 'total' ORDER BY id),
       jsonb_object_agg_unique(docb ->> 'order_id', docb -> 'status'),
       json_object_agg(docb ->> 'status', id)
FROM docs WHERE kind = 'order' AND id <= 8;

--@ error 22030
SELECT jsonb_object_agg_unique(docb ->> 'status', id) FROM docs WHERE kind = 'order';

SELECT docb -> 'lines' -> 0, docb #> '{lines,0,tags}', docb #>> '{lines,0,tags,1}', (docb -> 'customer') - 'name',
       docb - '{status,lines,customer}'::text[], docb #- '{lines,0}', (docb -> 'lines') - 0, (docb -> 'lines') - -1,
       (docb -> 'lines') || '[{"line": 99}]', docb -> 'customer' || '{"vip": true}', '1'::jsonb || '[2]',
       docb ? 'notes', docb ?| ARRAY['notes', 'status'], docb ?& ARRAY['notes', 'status'],
       docb @> '{"status": "shipped"}', '{"status": "shipped"}' <@ docb
FROM docs WHERE id = 2;

--@ error 22P02
SELECT docb #- '{lines,x}' FROM docs WHERE id = 2;

--@ error 22023
SELECT '{"a": 1}'::jsonb - 0;

SELECT id, json_typeof(doc -> 'priority'), jsonb_typeof(docb -> 'discount'), json_array_length(doc -> 'lines'),
       jsonb_array_length(docb -> 'lines'), json_extract_path_text(doc, 'customer', 'name'),
       jsonb_extract_path(docb, 'lines', '0', 'tags')
FROM docs WHERE kind = 'order' AND id BETWEEN 30 AND 35 ORDER BY id;

-- jsonb's own ordering, hashing and equality.
SELECT docb, count(*) OVER (PARTITION BY docb) FROM docs WHERE kind = 'odd' AND docb IS NOT NULL AND id < 316 ORDER BY docb, id;

SELECT jsonb_hash(docb), jsonb_hash_extended(docb, 7), jsonb_typeof(docb) FROM docs WHERE id IN (1, 241, 301, 307, 308) ORDER BY id;

SELECT docb -> 'status' AS st, count(*), max((docb ->> 'total')::numeric), jsonb_agg(DISTINCT docb -> 'priority')
FROM docs WHERE kind = 'order' GROUP BY docb -> 'status' ORDER BY 1;

--------------------------------------------------------------------------
-- Subscripting
--------------------------------------------------------------------------

SELECT docb['customer']['name'], docb['lines'][0]['sku'], docb['lines'][-1]['line'], docb['nope']['x'],
       docb['lines']['0'], docb['lines'][100], (docb['order_id'])::int + 1
FROM docs WHERE id = 4;

UPDATE docs SET docb['notes'] = '"rush"', docb['lines'][0]['qty'] = '99', docb['flags'][2] = 'true',
                docb['customer']['tier']['level'] = '3'
WHERE id = 4 RETURNING docb['notes'], docb['lines'][0], docb['flags'], docb['customer'];

UPDATE docs SET docb['lines'][-1]['qty'] = '0' WHERE id = 4 RETURNING docb #> '{lines,-1}';

--@ error 22023
UPDATE docs SET docb['status']['x'] = '1' WHERE id = 4;

--@ error 22P02
UPDATE docs SET docb['lines']['x'] = '1' WHERE id = 4;

--@ error 42804
SELECT docb['lines'][1:2] FROM docs WHERE id = 4;

--@ error 22023
UPDATE docs SET docb['lines'][-10] = '1' WHERE id = 4;

--@ error 42804
SELECT doc['customer'] FROM docs WHERE id = 4;

UPDATE docs SET docb['customer'] = NULL WHERE id = 5 RETURNING docb -> 'customer';

SELECT id, docb['notes'], docb['flags'], JSON_VALUE(docb, '$.lines[0].qty' RETURNING int) FROM docs WHERE id IN (4, 5) ORDER BY id;

--------------------------------------------------------------------------
-- GIN indexes
--------------------------------------------------------------------------

CREATE INDEX docs_gin ON docs USING gin (docb);
CREATE INDEX docs_gin_path ON docs USING gin ((docb -> 'lines') jsonb_path_ops);
CREATE INDEX docs_gin_cust ON docs USING gin ((docb -> 'customer') jsonb_path_ops);

ANALYZE docs;

SELECT id FROM docs WHERE docb @> '{"status": "returned", "lines": [{"tags": ["bulk"]}]}' ORDER BY id;
SELECT id FROM docs WHERE docb ? 'vip' AND docb ?& ARRAY['address', 'phones'] ORDER BY id;
SELECT id FROM docs WHERE docb ?| ARRAY['notes', '$', 'k'] ORDER BY id;
SELECT id FROM docs WHERE docb -> 'lines' @> '[{"sku": "SKU-007", "qty": 2}]' ORDER BY id;
SELECT id FROM docs WHERE docb -> 'lines' @? '$[*] ? (@.price > 280 && @.qty == 6)' ORDER BY id;
SELECT id FROM docs WHERE docb @@ '$.customer.id == 13' ORDER BY id;
SELECT id FROM docs WHERE docb -> 'customer' @@ '$.email starts with "c3"' ORDER BY id;

SET enable_seqscan = off;

EXPLAIN (COSTS OFF) SELECT id FROM docs WHERE docb @> '{"status": "returned", "lines": [{"tags": ["bulk"]}]}' ORDER BY id;
SELECT id FROM docs WHERE docb @> '{"status": "returned", "lines": [{"tags": ["bulk"]}]}' ORDER BY id;

EXPLAIN (COSTS OFF) SELECT id FROM docs WHERE docb ? 'vip' AND docb ?& ARRAY['address', 'phones'] ORDER BY id;
SELECT id FROM docs WHERE docb ? 'vip' AND docb ?& ARRAY['address', 'phones'] ORDER BY id;

EXPLAIN (COSTS OFF) SELECT id FROM docs WHERE docb ?| ARRAY['notes', '$', 'k'] ORDER BY id;
SELECT id FROM docs WHERE docb ?| ARRAY['notes', '$', 'k'] ORDER BY id;

EXPLAIN (COSTS OFF) SELECT id FROM docs WHERE docb -> 'lines' @> '[{"sku": "SKU-007", "qty": 2}]' ORDER BY id;
SELECT id FROM docs WHERE docb -> 'lines' @> '[{"sku": "SKU-007", "qty": 2}]' ORDER BY id;

EXPLAIN (COSTS OFF) SELECT id FROM docs WHERE docb -> 'lines' @? '$[*] ? (@.price > 280 && @.qty == 6)' ORDER BY id;
SELECT id FROM docs WHERE docb -> 'lines' @? '$[*] ? (@.price > 280 && @.qty == 6)' ORDER BY id;

EXPLAIN (COSTS OFF) SELECT id FROM docs WHERE docb @@ '$.customer.id == 13' ORDER BY id;
SELECT id FROM docs WHERE docb @@ '$.customer.id == 13' ORDER BY id;

EXPLAIN SELECT id FROM docs WHERE docb -> 'customer' @@ '$.email starts with "c3"' ORDER BY id;
SELECT id FROM docs WHERE docb -> 'customer' @@ '$.email starts with "c3"' ORDER BY id;

EXPLAIN (COSTS OFF) SELECT id FROM docs WHERE docb @? '$.** ? (@ == "dollar")' ORDER BY id;
SELECT id FROM docs WHERE docb @? '$.** ? (@ == "dollar")' ORDER BY id;

EXPLAIN (COSTS OFF) SELECT id FROM docs WHERE JSON_EXISTS(docb, '$ ? (@.status == "new")') ORDER BY id;

EXPLAIN (COSTS OFF) SELECT id FROM docs WHERE docb @> '[]' ORDER BY id;
SELECT id FROM docs WHERE docb @> '[]' ORDER BY id;

RESET enable_seqscan;

-- Changing indexed documents.
UPDATE docs SET docb = jsonb_set(docb, '{status}', '"returned"') WHERE id IN (1, 2) RETURNING id, docb -> 'status';

SET enable_seqscan = off;
SELECT id FROM docs WHERE docb @> '{"status": "returned"}' AND id < 30 ORDER BY id;
RESET enable_seqscan;

DELETE FROM docs WHERE id = 2;

--------------------------------------------------------------------------
-- Parameters and binary results
--------------------------------------------------------------------------

--@ bind '{"a": [1, 2, 3], "b": "x"}' '$.a[*] ? (@ > $min)' 1
SELECT jsonb_path_query_array($1::jsonb, $2::jsonpath, jsonb_build_object('min', $3::int)),
       JSON_QUERY($1::jsonb, '$.a' RETURNING text), JSON_VALUE($1::jsonb, '$.b');

--@ bind 1001 '$.lines[*].sku'
SELECT id, jsonb_path_query_array(docb, $2::jsonpath) FROM docs WHERE (docb ->> 'order_id')::int = $1;

--@ bind '{"status": "paid"}'
SELECT count(*) FROM docs WHERE docb @> $1::jsonb;

--@ bind '{"x": 1, "x": 2}' 'strict $.x'
SELECT $1::json, $1::jsonb, $2::jsonpath, $1::text IS JSON WITH UNIQUE KEYS;

--@ bind '$.a ? ('
--@ error 42601
SELECT $1::jsonpath;

--@ binary
SELECT id, doc, docb, (docb -> 'lines')::json, '$.lines[*] ? (@.qty > 2)'::jsonpath FROM docs WHERE id IN (1, 307, 309, 311) ORDER BY id;

--@ binary
SELECT JSON_VALUE(docb, '$.order_id' RETURNING int), JSON_QUERY(docb, '$.customer'), JSON_OBJECT('id': id RETURNING jsonb),
       JSON_ARRAY(id, kind RETURNING json), docb IS JSON OBJECT, jsonb_path_query_first(docb, '$.lines[0]')
FROM docs WHERE id IN (3, 4) ORDER BY id;

--@ binary
--@ bind '{"k": [true, null]}' '$.k[0]'
SELECT $1::jsonb, $2::jsonpath, $1::jsonb @? $2::jsonpath;

--@ binary
SELECT jt.* FROM docs d, JSON_TABLE(d.docb, '$.lines[*]' COLUMNS (n FOR ORDINALITY, sku text, price numeric, tags jsonb)) jt
WHERE d.id = 4 ORDER BY n;

-- Copy the documents out and back in.
CREATE TABLE docs_copy (LIKE docs);

COPY (SELECT id, kind, doc, docb FROM docs WHERE id IN (1, 307, 309, 312, 315) ORDER BY id) TO '@RUN@/docs.txt';

COPY docs_copy FROM '@RUN@/docs.txt';

SELECT c.id, c.doc::text = d.doc::text AS same_json, c.docb = d.docb AS same_jsonb
FROM docs_copy c JOIN docs d USING (id) ORDER BY c.id;

COPY (SELECT docb FROM docs WHERE id IN (309, 312) ORDER BY id) TO STDOUT;
