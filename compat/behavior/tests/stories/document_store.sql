-- An application that uses Postgres as a document database.
--
-- Collections are tables of jsonb documents with a few columns generated
-- from them (one of them a tsvector for search).  Documents are validated
-- by CHECK constraints, a domain and IS JSON; loaded by INSERT, COPY of
-- JSON lines and jsonb_to_recordset; changed in place by jsonb_set,
-- jsonb_insert, ||, -, #- and subscripting, by two sessions at once (the
-- lost update of read-modify-write, and optimistic locking with a version
-- field); queried by containment, existence and jsonpath through every
-- index kind that can serve them; aggregated by unnesting and re-nesting;
-- searched by full text; paged by keyset.  Then the documents' shape is
-- migrated in batches, a hot field becomes a real column, a large
-- document shows what TOAST does, a trigger keeps the history of changes,
-- and old documents are archived away.
--
-- Sessions: main, w1 and w2 (two application servers writing at once).

------------------------------------------------------------------------------
-- Collections.
------------------------------------------------------------------------------

CREATE DOMAIN product_doc AS jsonb
    CHECK (jsonb_typeof(VALUE) = 'object')
    CHECK (VALUE ?& ARRAY['sku', 'type', 'name', 'price'])
    CHECK (jsonb_typeof(VALUE -> 'price') = 'number');

CREATE TABLE products (
    id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    doc product_doc NOT NULL,
    sku text GENERATED ALWAYS AS (doc ->> 'sku') STORED UNIQUE,
    price numeric GENERATED ALWAYS AS ((doc ->> 'price')::numeric) STORED,
    kind text GENERATED ALWAYS AS (doc ->> 'type') STORED,
    search tsvector GENERATED ALWAYS AS (
        setweight(to_tsvector('english', coalesce(doc ->> 'name', '')), 'A') ||
        setweight(to_tsvector('english', coalesce(doc ->> 'description', '')), 'B') ||
        setweight(jsonb_to_tsvector('english', coalesce(doc -> 'tags', '[]'), '["string"]'), 'C')) STORED,
    CONSTRAINT sku_format CHECK (doc @? '$.sku ? (@ like_regex "^[A-Z]{3}-[0-9]{4}$")'),
    CONSTRAINT known_type CHECK (doc ->> 'type' IN ('toy', 'kit', 'lamp', 'bag')),
    CONSTRAINT stock_is_counted CHECK (NOT doc ? 'stock' OR doc @@ '$.stock.qty.type() == "number" && $.stock.qty >= 0')
);

CREATE TABLE customers (
    id int PRIMARY KEY,
    doc jsonb NOT NULL CHECK (jsonb_typeof(doc) = 'object' AND doc ? 'email')
);
CREATE UNIQUE INDEX customers_email ON customers ((lower(doc ->> 'email')));
-- A virtual column may not use the domain.
--@ error 0A000
ALTER TABLE products ADD COLUMN type_v text GENERATED ALWAYS AS (doc ->> 'type') VIRTUAL;

CREATE TABLE orders (
    id int PRIMARY KEY,
    doc jsonb NOT NULL,
    customer_id int GENERATED ALWAYS AS ((doc ->> 'customer')::int) VIRTUAL,
    CONSTRAINT has_lines CHECK (jsonb_typeof(doc -> 'lines') = 'array' AND jsonb_array_length(doc -> 'lines') > 0),
    CONSTRAINT lines_well_formed CHECK (NOT doc @? '$.lines[*] ? (!exists(@.sku) || @.qty.type() != "number" || @.qty <= 0)')
);

-- Products, in all their variety: optional fields, arrays of objects, and
-- a rating that is sometimes a number and sometimes a string.
INSERT INTO products (doc)
SELECT jsonb_strip_nulls(jsonb_build_object(
    'sku', upper(left(t, 3)) || '-' || lpad(g::text, 4, '0'),
    'type', t,
    'name', initcap(adj || ' ' || t) || ' ' || g,
    'description', format('A %s %s for %s. %s', adj, t,
                          (ARRAY['children', 'campers', 'offices', 'gardens', 'reading'])[1 + g % 5],
                          CASE g % 9 WHEN 0 THEN 'Handmade in small batches.'
                                     WHEN 1 THEN 'Ships flat and assembles in minutes.'
                                     ELSE 'Easy to clean.' END),
    'price', round(4.99 + (g * 7919 % 20000) / 100.0, 2),
    'tags', CASE WHEN g % 3 = 0 THEN jsonb_build_array((ARRAY['new', 'sale', 'gift', 'eco', 'bestseller'])[1 + g % 5], 'limited')
                 ELSE jsonb_build_array((ARRAY['new', 'sale', 'gift', 'eco', 'bestseller'])[1 + g % 5]) END,
    'dims', CASE WHEN g % 3 = 0 THEN jsonb_build_object('w', 10 + g % 50, 'h', 5 + g % 30, 'unit', 'cm') END,
    'stock', CASE WHEN g % 10 <> 0 THEN jsonb_build_object('qty', g % 37, 'warehouse', (ARRAY['north', 'south'])[1 + g % 2]) END,
    'variants', CASE WHEN g % 5 = 0 THEN
                    (SELECT jsonb_agg(jsonb_build_object('color', c, 'surcharge', round(k * 1.5, 2)) ORDER BY k)
                     FROM unnest(ARRAY['red', 'green', 'blue']) WITH ORDINALITY u(c, k) WHERE k <= 2 + g % 2) END,
    'rating', CASE WHEN g % 11 = 0 THEN NULL
                   WHEN g % 7 = 0 THEN to_jsonb((1 + g % 5)::text)
                   ELSE to_jsonb(round(1 + (g % 40) / 10.0, 1)) END))
FROM generate_series(1, 400) g,
     LATERAL (SELECT (ARRAY['toy', 'kit', 'lamp', 'bag'])[1 + g % 4] AS t,
                     (ARRAY['wooden', 'brass', 'linen', 'paper', 'glass', 'woollen', 'steel'])[1 + g % 7] AS adj) x
ORDER BY g;

INSERT INTO customers
SELECT g, jsonb_strip_nulls(jsonb_build_object(
    'email', format('%s.%s%s@mail.example', lower(f), lower(l), g),
    'name', f || ' ' || l,
    'address', jsonb_build_object('city', (ARRAY['Oslo', 'Lyon', 'Graz', 'Porto', 'Turku'])[1 + g % 5],
                                  'country', (ARRAY['NO', 'FR', 'AT', 'PT', 'FI'])[1 + g % 5],
                                  'zip', CASE WHEN g % 4 = 0 THEN to_jsonb(1000 + g) ELSE to_jsonb(lpad((1000 + g)::text, 5, '0')) END),
    'prefs', jsonb_build_object('newsletter', g % 3 = 0, 'lang', (ARRAY['en', 'fr', 'de'])[1 + g % 3]),
    'phones', CASE WHEN g % 2 = 0 THEN jsonb_build_array(jsonb_build_object('kind', 'mobile', 'n', '+47 ' || (40000000 + g))) END,
    'tier', CASE WHEN g % 10 = 0 THEN 'gold' END))
FROM generate_series(1, 150) g,
     LATERAL (SELECT (ARRAY['Ada', 'Bo', 'Cleo', 'Dag', 'Eva', 'Finn'])[1 + g % 6] AS f,
                     (ARRAY['Berg', 'Holm', 'Lund', 'Strand'])[1 + g % 4] AS l) n;

INSERT INTO orders
SELECT g, jsonb_build_object(
    'customer', 1 + g * 7 % 150,
    'placed', ('2025-01-01'::date + g * 13 % 300)::text,
    'status', (ARRAY['open', 'paid', 'shipped', 'shipped', 'cancelled'])[1 + g % 5],
    'version', 1,
    'lines', (SELECT jsonb_agg(jsonb_build_object('sku', p.sku, 'qty', 1 + (g + k) % 3, 'price', p.price) ORDER BY k)
              FROM generate_series(1, 1 + g % 4) k JOIN products p ON p.id = 1 + (g * k * 13) % 400))
    || CASE WHEN g % 6 = 0 THEN jsonb_build_object('coupon', jsonb_build_object('code', 'SPRING', 'pct', 10)) ELSE '{}' END
FROM generate_series(1, 600) g;

SELECT id, sku, price, kind, doc FROM products WHERE id IN (1, 5, 7, 15, 30, 77) ORDER BY id;
SELECT id, doc FROM customers WHERE id IN (1, 4, 10) ORDER BY id;
SELECT id, jsonb_pretty(doc) FROM orders WHERE id = 6;
SELECT jsonb_typeof(doc -> 'rating') AS rating_type, count(*), min(doc ->> 'rating'), max(doc ->> 'rating')
FROM products GROUP BY 1 ORDER BY 1 NULLS FIRST;
SELECT key, jsonb_typeof(value) AS type, count(*) FROM products, jsonb_each(doc)
GROUP BY 1, 2 ORDER BY 1, 2;

-- What validation refuses.
--@ error 23514
INSERT INTO products (doc) VALUES ('{"sku": "toy-1", "type": "toy", "name": "x", "price": 1}');
--@ error 23514
INSERT INTO products (doc) VALUES ('{"sku": "TOY-9001", "type": "toy", "name": "x", "price": "1.00"}');
--@ error 23514
INSERT INTO products (doc) VALUES ('{"sku": "TOY-9001", "type": "toy", "name": "x"}');
--@ error 23514
INSERT INTO products (doc) VALUES ('["TOY-9001"]');
--@ error 23514
INSERT INTO products (doc) VALUES ('{"sku": "TOY-9001", "type": "robot", "name": "x", "price": 1}');
--@ error 23514
INSERT INTO products (doc) VALUES ('{"sku": "TOY-9001", "type": "toy", "name": "x", "price": 1, "stock": {"qty": "many"}}');
--@ error 23505
INSERT INTO products (doc) VALUES ('{"sku": "TOY-0004", "type": "toy", "name": "x", "price": 1}');
--@ error 428C9
INSERT INTO products (doc, sku) VALUES ('{"sku": "TOY-9001", "type": "toy", "name": "x", "price": 1}', 'TOY-9001');
--@ error 23514
INSERT INTO orders VALUES (9001, '{"customer": 1, "lines": []}');
--@ error 23514
INSERT INTO orders VALUES (9001, '{"customer": 1, "lines": [{"sku": "TOY-0004", "qty": 0}]}');
--@ error 23505
INSERT INTO customers VALUES (9001, '{"email": "ADA.LUND6@mail.example"}');
--@ error 22P02
INSERT INTO customers VALUES (9001, '{"email": "x@y", }');

------------------------------------------------------------------------------
-- Indexes, and the plans that use them.
------------------------------------------------------------------------------

SET max_parallel_maintenance_workers = 0;
CREATE INDEX products_doc ON products USING gin (doc);
CREATE INDEX orders_doc ON orders USING gin (doc jsonb_path_ops);
CREATE INDEX orders_status ON orders ((doc ->> 'status'));
CREATE INDEX orders_open_placed ON orders ((doc ->> 'placed')) WHERE doc ->> 'status' = 'open';
CREATE INDEX customers_zip ON customers USING hash ((doc -> 'address' ->> 'zip'));
CREATE INDEX products_price ON products (price, id);
CREATE INDEX products_search ON products USING gin (search);
-- A virtual generated column cannot be indexed.
--@ error 0A000
CREATE INDEX orders_customer ON orders (customer_id);

-- The same questions before and after ANALYZE.
EXPLAIN (COSTS OFF) SELECT id FROM products WHERE doc @> '{"tags": ["eco"]}';
EXPLAIN (COSTS OFF) SELECT id FROM products WHERE doc ? 'variants';
EXPLAIN (COSTS OFF) SELECT id FROM orders WHERE doc @> '{"status": "paid", "customer": 8}';
EXPLAIN (COSTS OFF) SELECT id FROM orders WHERE doc ->> 'status' = 'cancelled';
EXPLAIN (COSTS OFF) SELECT id FROM customers WHERE doc -> 'address' ->> 'zip' = '01010';
ANALYZE products, customers, orders;
EXPLAIN (COSTS OFF) SELECT id FROM products WHERE doc @> '{"tags": ["eco"]}';
EXPLAIN (COSTS OFF) SELECT id FROM products WHERE doc ? 'variants';
EXPLAIN (COSTS OFF) SELECT id FROM orders WHERE doc @> '{"status": "paid", "customer": 8}';
EXPLAIN (COSTS OFF) SELECT id FROM orders WHERE doc ->> 'status' = 'cancelled';
EXPLAIN (COSTS OFF) SELECT id FROM customers WHERE doc -> 'address' ->> 'zip' = '01010';
EXPLAIN (COSTS OFF) SELECT id FROM products WHERE doc @> '{"sku": "LAM-0030"}';
-- jsonb_path_ops serves containment and jsonpath, not key existence.
EXPLAIN (COSTS OFF) SELECT id FROM orders WHERE doc ? 'coupon';
EXPLAIN (COSTS OFF) SELECT id FROM orders WHERE doc @? '$.lines[*] ? (@.sku == "LAM-0002")';
EXPLAIN (COSTS OFF) SELECT id, doc ->> 'placed' FROM orders
WHERE doc ->> 'status' = 'open' AND doc ->> 'placed' < '2025-02-01' ORDER BY doc ->> 'placed';
EXPLAIN (COSTS OFF) SELECT id, price FROM products WHERE price BETWEEN 10 AND 12 ORDER BY price, id;

-- And the answers.
SELECT id, sku, doc -> 'tags' AS tags FROM products WHERE doc @> '{"tags": ["eco"]}' AND id < 60 ORDER BY id;
SELECT count(*) FILTER (WHERE doc ? 'variants') AS with_variants,
       count(*) FILTER (WHERE doc ?| ARRAY['dims', 'variants']) AS dims_or_variants,
       count(*) FILTER (WHERE doc ?& ARRAY['dims', 'variants']) AS dims_and_variants,
       count(*) FILTER (WHERE NOT doc ? 'stock') AS unstocked
FROM products;
SELECT id, doc -> 'status' AS status, doc -> 'placed' AS placed FROM orders
WHERE doc @> '{"status": "paid", "customer": 8}' ORDER BY id;
SELECT id, doc #> '{lines,0}' AS first_line FROM orders WHERE doc @? '$.lines[*] ? (@.sku == "LAM-0002")' ORDER BY id;
SELECT id, doc -> 'address' FROM customers WHERE doc -> 'address' ->> 'zip' = '01010' ORDER BY id;
-- The drifting rating: compared as text, as a number where it is one, and
-- by jsonpath, which converts.
SELECT count(*) FILTER (WHERE doc ->> 'rating' >= '4') AS as_text,
       count(*) FILTER (WHERE jsonb_typeof(doc -> 'rating') = 'number' AND (doc -> 'rating')::numeric >= 4) AS numbers_only,
       count(*) FILTER (WHERE doc @? '$.rating ? (@.double() >= 4)') AS by_jsonpath
FROM products;
--@ error 22023
SELECT count(*) FROM products WHERE (doc -> 'rating')::numeric >= 4;
SELECT id, sku, jsonb_path_query_array(doc, '$.variants[*] ? (@.surcharge > 2).color') AS dear_colors
FROM products WHERE doc @? '$.variants[*] ? (@.surcharge > 2)' AND id <= 40 ORDER BY id;

------------------------------------------------------------------------------
-- Partial updates.
------------------------------------------------------------------------------

UPDATE products SET doc = jsonb_set(doc, '{stock,qty}', to_jsonb((doc #>> '{stock,qty}')::int + 10))
WHERE id = 1 RETURNING id, doc -> 'stock';
UPDATE products SET doc = jsonb_set(doc, '{stock}', '{"qty": 0, "warehouse": "north"}', true)
WHERE id = 10 RETURNING id, doc -> 'stock';
UPDATE products SET doc = jsonb_insert(doc, '{tags,0}', '"featured"') WHERE id = 2 RETURNING doc -> 'tags';
UPDATE products SET doc = jsonb_insert(doc, '{tags,-1}', '"last"', true) WHERE id = 2 RETURNING doc -> 'tags';
UPDATE products SET doc = doc || '{"rating": 4.5, "badge": "staff pick"}' WHERE id = 7 RETURNING doc -> 'rating', doc -> 'badge';
UPDATE products SET doc = doc - 'badge' - 'dims' WHERE id IN (6, 7) RETURNING id, doc ? 'badge', doc ? 'dims';
UPDATE products SET doc = doc #- '{variants,0}' WHERE id = 5 RETURNING doc -> 'variants';
-- Subscripting assigns into the document, and creates what is missing.
UPDATE orders SET doc['status'] = '"paid"', doc['payment']['method'] = '"card"' WHERE id = 1
RETURNING doc -> 'status', doc -> 'payment';
UPDATE orders SET doc['lines'][0]['qty'] = '5' WHERE id = 2 RETURNING doc -> 'lines' -> 0;
--@ error 22P02
UPDATE orders SET doc['lines']['qty'] = '5' WHERE id = 2;
-- The generated columns follow the document.
UPDATE products SET doc = jsonb_set(doc, '{price}', '19.99') WHERE id = 3 RETURNING id, price, doc -> 'price';
UPDATE products SET doc = jsonb_set(doc, '{name}', '"Brass Lamp Deluxe"') WHERE id = 3
RETURNING id, search @@ to_tsquery('english', 'deluxe') AS found;
--@ error 23514
UPDATE products SET doc = doc - 'price' WHERE id = 3;

------------------------------------------------------------------------------
-- Two writers at once.
------------------------------------------------------------------------------

-- In-place expressions: the second writer waits, then applies its change
-- to the first one's result.  Both changes survive.
--@ session w1
BEGIN;
UPDATE orders SET doc = jsonb_set(doc, '{status}', '"shipped"') WHERE id = 10;
--@ session w2
--@ async
UPDATE orders SET doc = doc || '{"gift_note": "Happy birthday"}' WHERE id = 10 RETURNING doc -> 'status', doc -> 'gift_note';
--@ session w1
COMMIT;
--@ await w2
--@ session main
SELECT doc -> 'status', doc -> 'gift_note' FROM orders WHERE id = 10;

-- Read-modify-write: each writer reads the document, changes its copy and
-- writes the whole document back.  The second write erases the first.
-- (The copy is kept in a session setting, as a client would keep it.)
--@ session w1
SELECT set_config('app.doc', doc::text, false) IS NOT NULL FROM orders WHERE id = 11;
--@ session w2
SELECT set_config('app.doc', doc::text, false) IS NOT NULL FROM orders WHERE id = 11;
--@ session w1
UPDATE orders SET doc = jsonb_set(current_setting('app.doc')::jsonb, '{status}', '"shipped"') WHERE id = 11;
--@ session w2
UPDATE orders SET doc = current_setting('app.doc')::jsonb || '{"gift_note": "Congratulations"}' WHERE id = 11;
--@ session main
SELECT doc -> 'status' AS status_lost, doc -> 'gift_note' FROM orders WHERE id = 11;

-- Optimistic locking: a write must name the version it read.  The loser
-- writes nothing, reads again and retries.
--@ session w1
SELECT set_config('app.doc', doc::text, false) IS NOT NULL, doc -> 'version' FROM orders WHERE id = 12;
--@ session w2
SELECT set_config('app.doc', doc::text, false) IS NOT NULL, doc -> 'version' FROM orders WHERE id = 12;
--@ session w1
UPDATE orders SET doc = jsonb_set(current_setting('app.doc')::jsonb, '{status}', '"shipped"')
                        || jsonb_build_object('version', (current_setting('app.doc')::jsonb ->> 'version')::int + 1)
WHERE id = 12 AND doc -> 'version' = current_setting('app.doc')::jsonb -> 'version'
RETURNING doc -> 'version';
--@ session w2
UPDATE orders SET doc = (current_setting('app.doc')::jsonb || '{"gift_note": "Well done"}')
                        || jsonb_build_object('version', (current_setting('app.doc')::jsonb ->> 'version')::int + 1)
WHERE id = 12 AND doc -> 'version' = current_setting('app.doc')::jsonb -> 'version'
RETURNING doc -> 'version';
SELECT set_config('app.doc', doc::text, false) IS NOT NULL, doc -> 'version' FROM orders WHERE id = 12;
UPDATE orders SET doc = (current_setting('app.doc')::jsonb || '{"gift_note": "Well done"}')
                        || jsonb_build_object('version', (current_setting('app.doc')::jsonb ->> 'version')::int + 1)
WHERE id = 12 AND doc -> 'version' = current_setting('app.doc')::jsonb -> 'version'
RETURNING doc -> 'version';
--@ session main
SELECT doc -> 'status', doc -> 'gift_note', doc -> 'version' FROM orders WHERE id = 12;

-- An optimistic writer that races a pessimistic one: the version check is
-- made again on the row the waiter finally sees, and fails.
--@ session w1
BEGIN;
SELECT doc -> 'version' FROM orders WHERE id = 13 FOR UPDATE;
UPDATE orders SET doc = doc || jsonb_build_object('status', 'paid', 'version', (doc ->> 'version')::int + 1) WHERE id = 13;
--@ session w2
--@ async
UPDATE orders SET doc = doc || '{"status": "cancelled", "version": 2}' WHERE id = 13 AND doc @> '{"version": 1}'
RETURNING doc;
--@ session w1
COMMIT;
--@ await w2
--@ session main
SELECT doc -> 'status', doc -> 'version' FROM orders WHERE id = 13;

------------------------------------------------------------------------------
-- Loading in bulk.
------------------------------------------------------------------------------

-- Documents arrive as lines of JSON text.  The inbox insists on JSON
-- objects with unique keys; a bad line spoils the whole COPY.
CREATE TABLE inbox (n int PRIMARY KEY, raw text NOT NULL CHECK (raw IS JSON OBJECT WITH UNIQUE KEYS));
--@ error 23514
COPY inbox FROM STDIN;
1	{"sku": "KIT-0901", "type": "kit", "name": "Brass Kit 901", "price": 12.5}
2	{"sku": "KIT-0902", "type": "kit", "name": "Brass Kit 902", "price": 13.5, "price": 14}
\.
CREATE TABLE inbox_raw (n int PRIMARY KEY, raw text NOT NULL);
COPY inbox_raw FROM STDIN;
1	{"sku": "KIT-0901", "type": "kit", "name": "Brass Kit 901", "price": 12.5, "tags": ["new"]}
2	{"sku": "KIT-0902", "type": "kit", "name": "Brass Kit 902", "price": 13.5, "price": 14}
3	["not", "an", "object"]
4	{"sku": "LAM-0903", "type": "lamp", "name": "Paper Lamp 903", "price": 22, "description": "A paper lamp with a \\"warm\\" glow."}
5	{"sku": "BAG-0904", "type": "bag", "name": "Linen Bag 904", "price": 9.75, "rating": "5"
6	{"sku": "TOY-0905", "type": "toy", "name": "Wooden Toy 905", "price": 7, "stock": {"qty": 3, "warehouse": "south"}}
\.
SELECT n, raw IS JSON AS json, raw IS JSON OBJECT AS object, raw IS JSON WITH UNIQUE KEYS AS unique_keys
FROM inbox_raw ORDER BY n;
INSERT INTO inbox SELECT n, raw FROM inbox_raw WHERE raw IS JSON OBJECT WITH UNIQUE KEYS;
INSERT INTO products (doc) SELECT raw::jsonb FROM inbox ORDER BY n RETURNING id, sku, price, doc ->> 'description';
-- jsonb keeps the last of duplicate keys.
SELECT raw::jsonb -> 'price' FROM inbox_raw WHERE n = 2;

-- Customers from a JSON array, through a row type and through a column list.
CREATE TYPE customer_import AS (id int, email text, name text, city text, newsletter boolean);
INSERT INTO customers
SELECT r.id, jsonb_strip_nulls(jsonb_build_object('email', r.email, 'name', r.name,
                                                  'address', jsonb_build_object('city', r.city),
                                                  'prefs', jsonb_build_object('newsletter', r.newsletter)))
FROM jsonb_populate_recordset(NULL::customer_import,
     '[{"id": 201, "email": "kim@mail.example", "name": "Kim Aho", "city": "Turku", "newsletter": true},
       {"id": 202, "email": "lea@mail.example", "name": "Lea Moe", "city": "Oslo", "extra": "ignored"},
       {"id": 203, "email": "max@mail.example", "city": "Lyon", "newsletter": false}]') r
RETURNING id, doc;
SELECT * FROM jsonb_to_recordset('[{"id": 204, "email": "ned@mail.example", "since": "2025-03-01"},
                                   {"id": 205, "email": "ola@mail.example", "since": null}]')
    AS r(id int, email text, since date, missing text);
-- An upsert on the document's own unique key merges the documents.
INSERT INTO customers VALUES (206, '{"email": "KIM@mail.example", "phones": [{"kind": "home", "n": "+358 2 123"}]}')
ON CONFLICT ((lower(doc ->> 'email'))) DO UPDATE SET doc = customers.doc || excluded.doc
RETURNING id, doc;
INSERT INTO customers VALUES (206, '{"email": "pia@mail.example"}')
ON CONFLICT ((lower(doc ->> 'email'))) DO NOTHING RETURNING id;

------------------------------------------------------------------------------
-- Aggregation pipelines and joins.
------------------------------------------------------------------------------

-- Units and revenue per product type, by unnesting the order lines ...
SELECT p.kind, count(DISTINCT o.id) AS orders, sum((l ->> 'qty')::int) AS units,
       sum((l ->> 'qty')::int * (l ->> 'price')::numeric) AS revenue
FROM orders o CROSS JOIN LATERAL jsonb_array_elements(o.doc -> 'lines') l
     JOIN products p ON p.sku = l ->> 'sku'
WHERE o.doc ->> 'status' <> 'cancelled'
GROUP BY ROLLUP (p.kind) ORDER BY p.kind NULLS LAST;
-- ... and the same by JSON_TABLE.
SELECT p.kind, count(DISTINCT o.id) AS orders, sum(jt.qty) AS units, sum(jt.qty * jt.price) AS revenue
FROM orders o,
     JSON_TABLE(o.doc, '$' COLUMNS (
         status text PATH '$.status',
         NESTED PATH '$.lines[*]' COLUMNS (sku text PATH '$.sku', qty int PATH '$.qty', price numeric PATH '$.price'))) jt
     JOIN products p ON p.sku = jt.sku
WHERE jt.status <> 'cancelled'
GROUP BY ROLLUP (p.kind) ORDER BY p.kind NULLS LAST;
-- Each customer's orders re-nested into one document.
SELECT c.id, jsonb_build_object(
           'customer', c.doc ->> 'name',
           'city', c.doc #>> '{address,city}',
           'orders', jsonb_agg(jsonb_build_object('id', o.id, 'status', o.doc -> 'status',
                                                  'items', jsonb_array_length(o.doc -> 'lines')) ORDER BY o.id),
           'by_status', (SELECT jsonb_object_agg(s, n ORDER BY s) FROM (
                             SELECT o2.doc ->> 'status' AS s, count(*) AS n FROM orders o2
                             WHERE o2.doc -> 'customer' = to_jsonb(c.id) GROUP BY 1) x)) AS summary
FROM customers c JOIN orders o ON o.doc -> 'customer' = to_jsonb(c.id)
WHERE c.id IN (8, 15, 22)
GROUP BY c.id ORDER BY c.id;
-- Customers per country with their tiers and languages.
SELECT doc #>> '{address,country}' AS country, count(*),
       jsonb_object_agg(id, doc -> 'tier' ORDER BY id) FILTER (WHERE doc ? 'tier') AS gold,
       array_agg(DISTINCT doc #>> '{prefs,lang}' ORDER BY doc #>> '{prefs,lang}') AS langs
FROM customers GROUP BY 1 ORDER BY 1 NULLS LAST;
-- Orders that name a product that does not exist, and coupons used.
SELECT o.id, l ->> 'sku' FROM orders o, jsonb_array_elements(o.doc -> 'lines') l
WHERE NOT EXISTS (SELECT 1 FROM products p WHERE p.sku = l ->> 'sku') ORDER BY 1;
SELECT doc #>> '{coupon,code}' AS code, count(*), sum((doc #>> '{coupon,pct}')::int)
FROM orders WHERE doc @> '{"coupon": {"code": "SPRING"}}' GROUP BY 1;

------------------------------------------------------------------------------
-- Full-text search and pagination.
------------------------------------------------------------------------------

EXPLAIN (COSTS OFF) SELECT id FROM products WHERE search @@ websearch_to_tsquery('english', 'glass lamp');
SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM products WHERE search @@ websearch_to_tsquery('english', 'glass lamp');
RESET enable_seqscan;
SELECT id, sku, doc ->> 'name' AS name,
       ts_rank(search, q) AS rank,
       ts_headline('english', doc ->> 'description', q, 'StartSel=[, StopSel=], MaxWords=8, MinWords=3') AS snippet
FROM products, websearch_to_tsquery('english', 'glass lamp') q
WHERE search @@ q ORDER BY rank DESC, id LIMIT 8;
SELECT id, doc ->> 'name', ts_rank_cd(search, q) AS rank
FROM products, websearch_to_tsquery('english', '"ships flat" -toy or limited handmade') q
WHERE search @@ q ORDER BY rank DESC, id LIMIT 6;
SELECT count(*) FILTER (WHERE search @@ to_tsquery('english', 'eco')) AS tagged_eco,
       count(*) FILTER (WHERE search @@ to_tsquery('english', 'eco:C')) AS eco_as_tag,
       count(*) FILTER (WHERE search @@ to_tsquery('english', 'brass:A')) AS brass_in_name,
       count(*) FILTER (WHERE search @@ to_tsquery('english', 'garden:*')) AS gardens
FROM products;

-- Keyset pagination on (price, id): each page starts after the last row of
-- the one before.
SELECT id, sku, price FROM products ORDER BY price, id LIMIT 5;
--@ bind 7 410
SELECT id, sku, price FROM products WHERE (price, id) > ($1::numeric, $2::int) ORDER BY price, id LIMIT 5;
--@ bind 9.47 192
SELECT id, sku, price FROM products WHERE (price, id) > ($1::numeric, $2::int) ORDER BY price, id LIMIT 5;
EXPLAIN (COSTS OFF) SELECT id, sku, price FROM products WHERE (price, id) > (9.47, 192) ORDER BY price, id LIMIT 5;

------------------------------------------------------------------------------
-- History of changes, by trigger.
------------------------------------------------------------------------------

CREATE TABLE history (
    n bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    collection text NOT NULL,
    doc_id int NOT NULL,
    at timestamptz NOT NULL DEFAULT coalesce(nullif(current_setting('app.clock', true), '')::timestamptz, '2025-01-01'),
    op text NOT NULL,
    set_keys jsonb,
    removed_keys text[]
);
CREATE FUNCTION record_history() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' AND OLD.doc = NEW.doc THEN
        RETURN NULL;
    END IF;
    INSERT INTO history (collection, doc_id, op, set_keys, removed_keys)
    SELECT TG_TABLE_NAME, coalesce(NEW.id, OLD.id), TG_OP,
           (SELECT jsonb_object_agg(key, value) FROM jsonb_each(NEW.doc)
            WHERE OLD.doc IS NULL OR NOT OLD.doc @> jsonb_build_object(key, value)),
           (SELECT array_agg(k ORDER BY k) FROM jsonb_object_keys(OLD.doc) k WHERE NEW.doc IS NULL OR NOT NEW.doc ? k);
    RETURN NULL;
END $$;
CREATE TRIGGER history AFTER INSERT OR UPDATE OR DELETE ON orders FOR EACH ROW EXECUTE FUNCTION record_history();
CREATE TRIGGER history AFTER INSERT OR UPDATE OR DELETE ON products FOR EACH ROW EXECUTE FUNCTION record_history();

SET app.clock = '2025-06-01 10:00+00';
UPDATE orders SET doc = (doc || '{"status": "shipped", "carrier": "posten"}') - 'coupon' WHERE id IN (24, 25);
UPDATE orders SET doc = doc WHERE id = 26;
SET app.clock = '2025-06-02 10:00+00';
UPDATE products SET doc = jsonb_set(doc, '{stock,qty}', '0') WHERE doc @> '{"stock": {"warehouse": "north"}}' AND id < 12;
SELECT collection, doc_id, at, op, set_keys, removed_keys FROM history ORDER BY n;

------------------------------------------------------------------------------
-- Migrating the documents' shape, in batches.
------------------------------------------------------------------------------

-- dims becomes dimensions, the rating becomes a number everywhere, and the
-- customer's name is split in two.
CREATE TABLE migration_progress (step text, batch int, rows int, last_id int, PRIMARY KEY (step, batch));
CREATE PROCEDURE migrate_products(batch_size int) LANGUAGE plpgsql AS $$
DECLARE
    b int := 0;
    done int;
    last int := 0;
BEGIN
    LOOP
        b := b + 1;
        WITH batch AS (
            SELECT id FROM products
            WHERE id > last AND (doc ? 'dims' OR jsonb_typeof(doc -> 'rating') = 'string')
            ORDER BY id LIMIT batch_size
        ), changed AS (
            UPDATE products p
            SET doc = (CASE WHEN p.doc ? 'dims' THEN p.doc - 'dims' || jsonb_build_object('dimensions', p.doc -> 'dims')
                            ELSE p.doc END)
                      || CASE WHEN jsonb_typeof(p.doc -> 'rating') = 'string'
                              THEN jsonb_build_object('rating', (p.doc ->> 'rating')::numeric) ELSE '{}' END
            FROM batch WHERE p.id = batch.id
            RETURNING p.id
        )
        SELECT count(*), max(id) INTO done, last FROM changed;
        EXIT WHEN done = 0;
        INSERT INTO migration_progress VALUES ('products', b, done, last);
        COMMIT;
    END LOOP;
END $$;
SET app.clock = '2025-07-01 03:00+00';
CALL migrate_products(40);
SELECT * FROM migration_progress ORDER BY step, batch;
SELECT count(*) FILTER (WHERE doc ? 'dims') AS old_key, count(*) FILTER (WHERE doc ? 'dimensions') AS new_key,
       count(*) FILTER (WHERE jsonb_typeof(doc -> 'rating') = 'string') AS string_ratings
FROM products;
SELECT count(*), min(at), max(at) FROM history WHERE at = '2025-07-01 03:00+00';
SELECT count(*) FILTER (WHERE doc @? '$.rating ? (@ >= 4)') AS rated_4_up FROM products;

UPDATE customers
SET doc = doc - 'name' || jsonb_build_object('name', jsonb_build_object('first', split_part(doc ->> 'name', ' ', 1),
                                                                        'last', split_part(doc ->> 'name', ' ', 2)))
WHERE id IN (SELECT id FROM customers WHERE jsonb_typeof(doc -> 'name') = 'string' ORDER BY id LIMIT 100);
INSERT INTO migration_progress SELECT 'customers', 1, count(*), max(id) FROM customers WHERE jsonb_typeof(doc -> 'name') = 'object';
UPDATE customers
SET doc = doc - 'name' || jsonb_build_object('name', jsonb_build_object('first', split_part(doc ->> 'name', ' ', 1),
                                                                        'last', split_part(doc ->> 'name', ' ', 2)))
WHERE id IN (SELECT id FROM customers WHERE jsonb_typeof(doc -> 'name') = 'string' ORDER BY id LIMIT 100);
SELECT id, doc -> 'name' FROM customers WHERE id IN (1, 150, 201, 203) ORDER BY id;
SELECT jsonb_typeof(doc -> 'name'), count(*) FROM customers GROUP BY 1 ORDER BY 1 NULLS FIRST;

-- The status is read on every request: it becomes a real column.
ALTER TABLE orders ADD COLUMN status text;
UPDATE orders SET status = doc ->> 'status' WHERE id <= 300;
--@ error 23502
ALTER TABLE orders ALTER status SET NOT NULL;
UPDATE orders SET status = doc ->> 'status' WHERE status IS NULL;
ALTER TABLE orders ALTER status SET NOT NULL;
ALTER TABLE orders ADD CONSTRAINT status_known CHECK (status IN ('open', 'paid', 'shipped', 'cancelled'));
CREATE FUNCTION orders_status_sync() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'INSERT' OR NEW.doc -> 'status' IS DISTINCT FROM OLD.doc -> 'status' THEN
        NEW.status := NEW.doc ->> 'status';
    ELSIF NEW.status IS DISTINCT FROM OLD.status THEN
        NEW.doc := jsonb_set(NEW.doc, '{status}', to_jsonb(NEW.status));
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER orders_status_sync BEFORE INSERT OR UPDATE ON orders FOR EACH ROW EXECUTE FUNCTION orders_status_sync();
DROP INDEX orders_status;
CREATE INDEX orders_status ON orders (status);
ANALYZE orders;
UPDATE orders SET status = 'paid' WHERE id = 30 RETURNING status, doc -> 'status';
UPDATE orders SET doc['status'] = '"cancelled"' WHERE id = 31 RETURNING status, doc -> 'status';
--@ error 23514
UPDATE orders SET doc['status'] = '"lost"' WHERE id = 32;
SELECT status, count(*), count(*) FILTER (WHERE doc ->> 'status' = status) AS agree FROM orders GROUP BY status ORDER BY status;
EXPLAIN (COSTS OFF) SELECT id FROM orders WHERE status = 'cancelled';

------------------------------------------------------------------------------
-- One large document.
------------------------------------------------------------------------------

SET app.clock = '2025-08-01 09:00+00';
INSERT INTO products (doc)
SELECT jsonb_build_object('sku', 'KIT-0999', 'type', 'kit', 'name', 'Workshop Kit 999', 'price', 499,
                          'manual', (SELECT jsonb_agg(jsonb_build_object('step', g, 'text', md5(g::text) || ' ' || repeat('tighten ', g % 5)))
                                     FROM generate_series(1, 3000) g))
RETURNING id, pg_column_size(doc) AS stored, octet_length(doc::text) AS text_length;
SELECT c.relname, t.relname IS NOT NULL AS has_toast, a.attstorage, a.attcompression
FROM pg_class c LEFT JOIN pg_class t ON t.oid = c.reltoastrelid
     JOIN pg_attribute a ON a.attrelid = c.oid AND a.attname = 'doc'
WHERE c.relname = 'products';
SELECT pg_column_size(doc) AS stored, pg_column_compression(doc) AS method,
       pg_relation_size((SELECT reltoastrelid FROM pg_class WHERE relname = 'products')) AS toast_bytes
FROM products WHERE sku = 'KIT-0999';
-- Changing one small key writes the whole large document again.
UPDATE products SET doc = jsonb_set(doc, '{price}', '479') WHERE sku = 'KIT-0999';
SELECT pg_column_size(doc) AS stored, pg_column_compression(doc) AS method,
       pg_relation_size((SELECT reltoastrelid FROM pg_class WHERE relname = 'products')) AS toast_bytes
FROM products WHERE sku = 'KIT-0999';
-- Stored without compression from now on, and with pglz where compressed.
ALTER TABLE products ALTER COLUMN doc SET STORAGE EXTERNAL;
UPDATE products SET doc = jsonb_set(doc, '{price}', '469') WHERE sku = 'KIT-0999';
SELECT pg_column_size(doc) AS stored, pg_column_compression(doc) AS method,
       pg_relation_size((SELECT reltoastrelid FROM pg_class WHERE relname = 'products')) AS toast_bytes
FROM products WHERE sku = 'KIT-0999';
ALTER TABLE products ALTER COLUMN doc SET STORAGE EXTENDED, ALTER COLUMN doc SET COMPRESSION pglz;
UPDATE products SET doc = jsonb_set(doc, '{price}', '459') WHERE sku = 'KIT-0999';
SELECT pg_column_size(doc) AS stored, pg_column_compression(doc) AS method, doc -> 'price',
       jsonb_array_length(doc -> 'manual'), doc #>> '{manual,2999,text}'
FROM products WHERE sku = 'KIT-0999';
VACUUM products;
SELECT pg_relation_size((SELECT reltoastrelid FROM pg_class WHERE relname = 'products')) AS toast_bytes;
-- A short document stays in the row whatever the column says.
SELECT sku, pg_column_size(doc), pg_column_compression(doc) FROM products WHERE id IN (1, 2) ORDER BY id;
SELECT op, set_keys ->> 'price' AS price, removed_keys FROM history WHERE doc_id = (SELECT id FROM products WHERE sku = 'KIT-0999')
ORDER BY n;

------------------------------------------------------------------------------
-- A view per document type, and export.
------------------------------------------------------------------------------

CREATE VIEW lamps AS
SELECT id, sku, price, doc ->> 'name' AS name, (doc #>> '{dimensions,w}')::int AS width_cm,
       (doc #>> '{dimensions,h}')::int AS height_cm, (doc #>> '{stock,qty}')::int AS in_stock,
       (doc ->> 'rating')::numeric AS rating
FROM products WHERE kind = 'lamp';
CREATE VIEW bag_variants AS
SELECT p.id, p.sku, v.color, v.surcharge, p.price + v.surcharge AS variant_price
FROM products p, JSON_TABLE(p.doc, '$.variants[*]' COLUMNS (color text PATH '$.color', surcharge numeric PATH '$.surcharge')) v
WHERE p.kind = 'bag';
SELECT * FROM lamps WHERE width_cm IS NOT NULL ORDER BY id LIMIT 6;
SELECT * FROM bag_variants ORDER BY id, color LIMIT 8;
SELECT count(*), round(avg(rating), 3), sum(in_stock) FROM lamps;
-- The view is updatable, but not through a generated column or an expression.
--@ error 428C9
UPDATE lamps SET price = 1 WHERE id = 3;
--@ error 0A000
UPDATE lamps SET name = 'x' WHERE id = 3;

COPY (SELECT jsonb_agg(doc - 'manual' ORDER BY id) FROM products WHERE id IN (5, 10, 15)) TO STDOUT;
COPY (SELECT jsonb_build_object('id', id) || doc FROM orders WHERE id <= 3 ORDER BY id) TO STDOUT;

------------------------------------------------------------------------------
-- Deleting with archiving.
------------------------------------------------------------------------------

CREATE TABLE orders_archive (id int PRIMARY KEY, doc jsonb NOT NULL, archived_at timestamptz NOT NULL);
SET app.clock = '2025-09-01 00:00+00';
WITH moved AS (
    DELETE FROM orders WHERE status = 'cancelled' AND doc ->> 'placed' < '2025-04-01'
    RETURNING id, doc
)
INSERT INTO orders_archive
SELECT id, doc, current_setting('app.clock')::timestamptz FROM moved ORDER BY id
RETURNING id, doc ->> 'placed';
SELECT count(*), min(id), max(id) FROM orders_archive;
SELECT status, count(*) FROM orders GROUP BY status ORDER BY status;
SELECT op, count(*), count(*) FILTER (WHERE removed_keys @> '{lines,status}') AS whole_docs
FROM history WHERE at = '2025-09-01 00:00+00' GROUP BY op;
-- The search index and the GIN indexes still answer correctly afterwards.
VACUUM orders;
SELECT count(*) FROM orders WHERE doc @> '{"status": "cancelled"}';
SELECT count(*) FROM orders WHERE status = 'cancelled';
SELECT count(*) FROM products WHERE search @@ to_tsquery('english', 'lamp & glass');
