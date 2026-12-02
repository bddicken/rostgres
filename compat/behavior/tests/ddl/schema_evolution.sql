-- Schema evolution: a schema that keeps changing while it holds data.
--
-- A catalogue of items grows columns, changes their types, gains and loses
-- constraints, indexes, views, functions and triggers, is renamed,
-- partitioned, inherited from and moved between schemas.  After each change
-- the data and the catalogs are read back.  Most of it is left in place at
-- the end, so that the state probe and pg_dump have a rich schema to compare.

CREATE SCHEMA app;
CREATE SCHEMA archive;
SET search_path = app, public;
SELECT current_schemas(false), current_schema();

-- Catalog readers, in public.  Callers order the rows.
CREATE FUNCTION public.cols(rel regclass)
RETURNS TABLE (num int2, name name, type text, notnull bool, def text,
               missing text, gen "char", ident "char", dropped bool)
LANGUAGE sql STABLE AS $$
    SELECT a.attnum, a.attname, format_type(a.atttypid, a.atttypmod),
           a.attnotnull, pg_get_expr(d.adbin, d.adrelid),
           a.attmissingval::text, a.attgenerated, a.attidentity, a.attisdropped
    FROM pg_attribute a
         LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
    WHERE a.attrelid = rel AND a.attnum > 0
$$;

CREATE FUNCTION public.cons(rel regclass)
RETURNS TABLE (name name, type "char", validated bool, def text)
LANGUAGE sql STABLE AS $$
    SELECT conname, contype, convalidated, pg_get_constraintdef(oid)
    FROM pg_constraint WHERE conrelid = rel
$$;

CREATE FUNCTION public.idx(rel regclass)
RETURNS TABLE (name name, isunique bool, isvalid bool, natts int2, nkeyatts int2, def text)
LANGUAGE sql STABLE AS $$
    SELECT c.relname, i.indisunique, i.indisvalid, i.indnatts, i.indnkeyatts,
           pg_get_indexdef(i.indexrelid)
    FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid
    WHERE i.indrelid = rel
$$;

CREATE FUNCTION public.deps_on(obj regclass)
RETURNS TABLE (dependent text, referenced text, deptype "char")
LANGUAGE sql STABLE AS $$
    SELECT pg_describe_object(classid, objid, objsubid),
           pg_describe_object(refclassid, refobjid, refobjsubid), deptype
    FROM pg_depend
    WHERE refclassid = 'pg_class'::regclass AND refobjid = obj
$$;

-- Which statements rewrote the table: its relfilenode after each step.
CREATE TABLE public.rewrites (
    step     int GENERATED ALWAYS AS IDENTITY,
    what     text NOT NULL,
    filenode oid NOT NULL
);
CREATE PROCEDURE public.mark(what text, rel regclass) LANGUAGE sql AS $$
    INSERT INTO public.rewrites (what, filenode)
    SELECT what, relfilenode FROM pg_class WHERE oid = rel
$$;

-- 1. The first version: four columns, three thousand rows.
CREATE TABLE items (
    id    int PRIMARY KEY,
    name  text NOT NULL,
    price numeric(10,2),
    qty   int
);
INSERT INTO items
SELECT g, 'item-' || lpad(g::text, 4, '0'),
       round((g % 97) * 1.25 + 0.99, 2), (g * 7) % 50
FROM generate_series(1, 3000) g;
CALL mark('created', 'items');
SELECT count(*), sum(price), sum(qty), min(name), max(name) FROM items;
SELECT * FROM cols('items') ORDER BY num;
SELECT * FROM cons('items') ORDER BY name;

-- 2. Columns with defaults that need no rewrite: a constant and an
-- expression without volatile functions.  Old rows get the "missing" value.
ALTER TABLE items
    ADD COLUMN status text NOT NULL DEFAULT 'active',
    ADD COLUMN listed date DEFAULT date '2024-01-01' + 30,
    ADD COLUMN code text DEFAULT upper('ab' || 'cd') || length('xyz');
CALL mark('fast defaults', 'items');
SELECT * FROM cols('items') ORDER BY num;
INSERT INTO items (id, name, price, qty) VALUES (3001, 'item-3001', 5.00, 1);
SELECT id, name, status, listed, code FROM items
WHERE id IN (1, 1500, 3000, 3001) ORDER BY id;

-- A volatile default has to be computed per row: the table is rewritten.
CREATE SEQUENCE item_serial START 100;
ALTER TABLE items ADD COLUMN serial_no bigint DEFAULT nextval('item_serial');
CALL mark('volatile default', 'items');
SELECT min(serial_no), max(serial_no), count(DISTINCT serial_no) FROM items;
SELECT id, serial_no FROM items WHERE id IN (1, 2, 3000, 3001) ORDER BY id;
ALTER SEQUENCE item_serial OWNED BY items.serial_no;
--@ error 55000
ALTER SEQUENCE item_serial OWNED BY public.rewrites.step;
SELECT * FROM deps_on('item_serial') ORDER BY 1, 2, 3;

-- 3. Generated columns, stored and virtual.
ALTER TABLE items ADD COLUMN stock_value numeric GENERATED ALWAYS AS (price * qty) STORED;
ALTER TABLE items ADD COLUMN label text GENERATED ALWAYS AS (name || '#' || id::text) VIRTUAL;
CALL mark('generated columns', 'items');
SELECT id, price, qty, stock_value, label FROM items WHERE id IN (1, 2, 3001) ORDER BY id;
--@ error 428C9
INSERT INTO items (id, name, stock_value) VALUES (3002, 'item-3002', 1);
UPDATE items SET qty = qty + 1 WHERE id = 1 RETURNING id, qty, stock_value, label;
SELECT column_name, data_type, column_default, is_nullable, is_generated, generation_expression
FROM information_schema.columns
WHERE table_schema = 'app' AND table_name = 'items' ORDER BY ordinal_position;
--@ error 2BP01
ALTER TABLE items DROP COLUMN qty;
--@ error 0A000
ALTER TABLE items ALTER COLUMN price TYPE numeric(12,2);
ALTER TABLE items ALTER COLUMN stock_value SET EXPRESSION AS (price * qty * 2);
CALL mark('set expression', 'items');
SELECT id, stock_value FROM items WHERE id IN (1, 2, 3001) ORDER BY id;

-- A helper column and a generated column on it go away together.
ALTER TABLE items ADD COLUMN discount numeric DEFAULT 0,
                  ADD COLUMN net numeric GENERATED ALWAYS AS (price - discount) STORED;
--@ error 2BP01
ALTER TABLE items DROP COLUMN discount;
ALTER TABLE items DROP COLUMN discount CASCADE;

-- 4. DROP COLUMN only marks the attribute dropped.
ALTER TABLE items DROP COLUMN code;
SELECT * FROM cols('items') ORDER BY num;
--@ error 42703
SELECT code FROM items;

-- 5. Changing types.
--@ error 42804
ALTER TABLE items ALTER COLUMN status TYPE int;
--@ error 22012
ALTER TABLE items ALTER COLUMN serial_no TYPE int USING serial_no / (id - 1);
--@ error 22003
ALTER TABLE items ALTER COLUMN serial_no TYPE numeric(3,0);
ALTER TABLE items ALTER COLUMN listed TYPE timestamp
    USING listed + (id % 24) * interval '1 hour';
CALL mark('date to timestamp', 'items');
ALTER TABLE items ALTER COLUMN serial_no TYPE int;
CALL mark('bigint to int', 'items');
ALTER TABLE items ALTER COLUMN status TYPE varchar(20);
CALL mark('text to varchar(20)', 'items');
ALTER TABLE items ALTER COLUMN status TYPE varchar(30);
CALL mark('varchar(20) to varchar(30)', 'items');
--@ error 22001
ALTER TABLE items ALTER COLUMN status TYPE varchar(3);
SELECT id, listed, serial_no, status FROM items WHERE id IN (1, 23, 24, 3001) ORDER BY id;

-- 6. NOT NULL and defaults.
INSERT INTO items (id, name, price, qty) VALUES (3002, 'item-3002', NULL, NULL);
--@ error 23502
ALTER TABLE items ALTER COLUMN price SET NOT NULL;
UPDATE items SET price = 0.50 WHERE id = 3002;
ALTER TABLE items ALTER COLUMN price SET NOT NULL;
ALTER TABLE items ADD CONSTRAINT items_qty_required NOT NULL qty NOT VALID;
--@ error 23502
INSERT INTO items (id, name, price, qty) VALUES (3003, 'item-3003', 1, NULL);
--@ error 23502
ALTER TABLE items VALIDATE CONSTRAINT items_qty_required;
UPDATE items SET qty = 0 WHERE qty IS NULL;
ALTER TABLE items VALIDATE CONSTRAINT items_qty_required;
ALTER TABLE items ALTER COLUMN status DROP DEFAULT;
--@ error 23502
INSERT INTO items (id, name, price, qty) VALUES (3003, 'item-3003', 1, 1);
ALTER TABLE items ALTER COLUMN status SET DEFAULT 'new',
                  ALTER COLUMN qty SET DEFAULT 0,
                  ALTER COLUMN listed SET NOT NULL;
ALTER TABLE items ALTER COLUMN listed DROP NOT NULL;
INSERT INTO items (id, name, price) VALUES (3003, 'item-3003', 1)
RETURNING id, name, price, qty, status, listed, serial_no, stock_value, label;
SELECT * FROM cons('items') ORDER BY name;
SELECT * FROM cols('items') ORDER BY num;

-- 7. Views, a function and a trigger over the table.
CREATE VIEW cheap_items AS
    SELECT id, name, price, qty, listed FROM items WHERE price < 10;
CREATE VIEW cheap_in_stock AS
    SELECT id, name, price FROM cheap_items WHERE qty > 0;
CREATE FUNCTION stock_total(min_price numeric) RETURNS numeric
LANGUAGE sql STABLE
BEGIN ATOMIC
    SELECT sum(price * qty) FROM items WHERE price >= min_price;
END;
CREATE TABLE price_log (
    item_id   int NOT NULL,
    old_price numeric(10,2),
    new_price numeric(10,2),
    seq       int NOT NULL
);
CREATE SEQUENCE price_log_seq;
CREATE FUNCTION log_price() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.price IS DISTINCT FROM OLD.price THEN
        INSERT INTO price_log VALUES (OLD.id, OLD.price, NEW.price, nextval('price_log_seq'));
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER items_price_log AFTER UPDATE OF price ON items
    FOR EACH ROW EXECUTE FUNCTION log_price();
SELECT (SELECT sum(price) FROM cheap_items), (SELECT sum(price) FROM cheap_in_stock),
       stock_total(50), stock_total(100);
UPDATE items SET price = price + 1 WHERE id % 500 = 0;
SELECT * FROM price_log ORDER BY seq;
SELECT pg_get_viewdef('cheap_in_stock'::regclass, true);
SELECT pg_get_functiondef('stock_total'::regproc);
SELECT pg_get_triggerdef(oid, true) FROM pg_trigger WHERE tgrelid = 'items'::regclass AND NOT tgisinternal;
SELECT * FROM deps_on('items') ORDER BY 1, 2, 3;
SELECT view_name, table_name, column_name FROM information_schema.view_column_usage
WHERE view_schema = 'app' ORDER BY 1, 2, 3;

-- Dependents stand in the way.
--@ error 0A000
ALTER TABLE items ALTER COLUMN listed TYPE date;
--@ error 2BP01
ALTER TABLE items DROP COLUMN qty;
--@ error 2BP01
DROP VIEW cheap_items;
--@ error 42P07
CREATE VIEW cheap_items AS SELECT 1 AS one;
--@ error 42P16
CREATE OR REPLACE VIEW cheap_items AS SELECT id, name FROM items WHERE price < 10;
CREATE OR REPLACE VIEW cheap_items AS
    SELECT id, name, price, qty, listed, status FROM items WHERE price < 10;
SELECT pg_get_viewdef('cheap_items'::regclass, true);

-- 8. Renames reach every dependent.
ALTER TABLE items RENAME TO products;
ALTER TABLE products RENAME COLUMN qty TO on_hand;
ALTER TABLE products RENAME CONSTRAINT items_pkey TO products_pkey;
ALTER TABLE products RENAME CONSTRAINT items_qty_required TO products_on_hand_required;
--@ error 42701
ALTER TABLE products RENAME COLUMN name TO price;
--@ error 42P01
ALTER TABLE items RENAME TO goods;
--@ error 42704
ALTER TABLE products RENAME CONSTRAINT no_such TO other;
ALTER VIEW cheap_in_stock RENAME COLUMN price TO unit_price;
SELECT pg_get_viewdef('cheap_items'::regclass, true);
SELECT pg_get_viewdef('cheap_in_stock'::regclass, true);
SELECT pg_get_functiondef('stock_total'::regproc);
SELECT * FROM cons('products') ORDER BY name;
SELECT * FROM idx('products') ORDER BY name;
SELECT id, label, stock_total(100) FROM products WHERE id IN (1, 3003) ORDER BY id;

-- 9. Constraints added NOT VALID, a violating row, then VALIDATE.
UPDATE products SET on_hand = -5 WHERE id = 7;
ALTER TABLE products ADD CONSTRAINT on_hand_nonneg CHECK (on_hand >= 0) NOT VALID;
--@ error 23514
INSERT INTO products (id, name, price, on_hand) VALUES (3004, 'item-3004', 1, -1);
--@ error 23514
ALTER TABLE products VALIDATE CONSTRAINT on_hand_nonneg;
UPDATE products SET on_hand = 5 WHERE id = 7;
ALTER TABLE products VALIDATE CONSTRAINT on_hand_nonneg;
--@ error 23514
ALTER TABLE products ADD CONSTRAINT price_cap CHECK (price < 100);
ALTER TABLE products ADD CONSTRAINT price_cap CHECK (price < 1000);

CREATE TABLE categories (id int PRIMARY KEY, name text NOT NULL UNIQUE);
INSERT INTO categories SELECT g, 'cat-' || g FROM generate_series(1, 12) g;
ALTER TABLE products ADD COLUMN category_id int;
UPDATE products SET category_id = CASE WHEN id = 42 THEN 99 ELSE 1 + id % 12 END;
ALTER TABLE products ADD CONSTRAINT products_category_fk
    FOREIGN KEY (category_id) REFERENCES categories NOT VALID;
--@ error 23503
INSERT INTO products (id, name, price, category_id) VALUES (3004, 'item-3004', 1, 13);
--@ error 23503
ALTER TABLE products VALIDATE CONSTRAINT products_category_fk;
UPDATE products SET category_id = 12 WHERE id = 42;
ALTER TABLE products VALIDATE CONSTRAINT products_category_fk;
--@ error 23503
DELETE FROM categories WHERE id = 3;
--@ error 2BP01
DROP TABLE categories;
--@ error 2BP01
ALTER TABLE categories DROP CONSTRAINT categories_pkey;

UPDATE products SET name = 'item-0001' WHERE id = 3003;
--@ error 23505
ALTER TABLE products ADD CONSTRAINT products_name_key UNIQUE (name);
UPDATE products SET name = 'item-3003' WHERE id = 3003;
CREATE UNIQUE INDEX products_name_idx ON products (name);
ALTER TABLE products ADD CONSTRAINT products_name_key UNIQUE USING INDEX products_name_idx;
--@ error 23505
INSERT INTO products (id, name, price) VALUES (3004, 'item-0002', 1);
--@ error 42P07
ALTER TABLE products ADD CONSTRAINT products_name_key UNIQUE (name, id);
SELECT * FROM cons('products') ORDER BY name;
SELECT constraint_name, constraint_type, is_deferrable, enforced
FROM information_schema.table_constraints
WHERE table_schema = 'app' AND table_name = 'products' ORDER BY constraint_name;
SELECT constraint_name, column_name, ordinal_position
FROM information_schema.key_column_usage
WHERE table_schema = 'app' AND table_name = 'products' ORDER BY constraint_name, ordinal_position;

-- Exclusion constraints: room bookings must not overlap.
CREATE TABLE bookings (
    id     int PRIMARY KEY,
    room   int NOT NULL,
    during int4range NOT NULL
);
INSERT INTO bookings
SELECT g, g % 5, int4range(g * 10, g * 10 + 8) FROM generate_series(1, 400) g;
INSERT INTO bookings VALUES (401, 1, int4range(15, 25));
--@ error 23P01
ALTER TABLE bookings ADD CONSTRAINT no_overlap EXCLUDE USING gist (during WITH &&);
--@ error 0A000
ALTER TABLE bookings ADD CONSTRAINT no_overlap EXCLUDE USING gist (during WITH &&) NOT VALID;
DELETE FROM bookings WHERE id = 401;
ALTER TABLE bookings ADD CONSTRAINT no_overlap EXCLUDE USING gist (during WITH &&) WHERE (room > 0);
INSERT INTO bookings VALUES (401, 0, int4range(15, 25));
--@ error 23P01
INSERT INTO bookings VALUES (402, 2, int4range(16, 17));
SELECT * FROM cons('bookings') ORDER BY name;
SELECT * FROM idx('bookings') ORDER BY name;

-- 10. Identity columns and sequences.
CREATE TABLE suppliers (
    id   int GENERATED ALWAYS AS IDENTITY (START WITH 10 INCREMENT BY 5) PRIMARY KEY,
    name text NOT NULL
);
CREATE TABLE deliveries (
    id          bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
    supplier_id int NOT NULL REFERENCES suppliers ON DELETE CASCADE,
    product_id  int NOT NULL REFERENCES products,
    units       int NOT NULL
);
INSERT INTO suppliers (name) SELECT 'supplier ' || g FROM generate_series(1, 20) g;
INSERT INTO deliveries (supplier_id, product_id, units)
SELECT 10 + 5 * (g % 20), 1 + (g * 13) % 3000, 1 + g % 9 FROM generate_series(1, 1000) g;
--@ error 428C9
INSERT INTO suppliers (id, name) VALUES (1, 'explicit');
INSERT INTO suppliers (id, name) OVERRIDING SYSTEM VALUE VALUES (1, 'explicit') RETURNING *;
INSERT INTO deliveries (id, supplier_id, product_id, units) VALUES (5000, 1, 1, 1);
--@ error 23505
INSERT INTO deliveries (id, supplier_id, product_id, units) VALUES (5000, 1, 1, 1);
SELECT pg_get_serial_sequence('suppliers', 'id'), pg_get_serial_sequence('deliveries', 'id');
SELECT schemaname, sequencename, data_type, start_value, increment_by, max_value, last_value
FROM pg_sequences WHERE schemaname = 'app' ORDER BY sequencename;
ALTER TABLE suppliers ALTER COLUMN id SET GENERATED BY DEFAULT, ALTER COLUMN id RESTART WITH 1000;
ALTER SEQUENCE deliveries_id_seq RESTART WITH 6000 INCREMENT BY 2;
INSERT INTO suppliers (name) VALUES ('after restart') RETURNING id;
INSERT INTO deliveries (supplier_id, product_id, units) VALUES (1000, 2, 2), (1000, 3, 3) RETURNING id;
SELECT setval('item_serial', 9000, false), nextval('item_serial'), currval('item_serial');
ALTER SEQUENCE item_serial MAXVALUE 9002 NO CYCLE;
SELECT nextval('item_serial'), nextval('item_serial');
--@ error 2200H
SELECT nextval('item_serial');
ALTER SEQUENCE item_serial MAXVALUE 100000 RESTART WITH 5000;
SELECT column_name, is_identity, identity_generation, identity_start, identity_increment
FROM information_schema.columns
WHERE table_schema = 'app' AND table_name IN ('suppliers', 'deliveries') AND is_identity = 'YES'
ORDER BY table_name, column_name;
ALTER TABLE deliveries ADD COLUMN batch int;
--@ error 55000
ALTER TABLE deliveries ALTER COLUMN batch ADD GENERATED ALWAYS AS IDENTITY;
--@ error 2BP01
DROP SEQUENCE suppliers_id_seq;
--@ error 42809
DROP TABLE suppliers_id_seq;

-- 11. Indexes: unique, partial, expression, INCLUDE, concurrently.
CREATE INDEX products_cat_idx ON products (category_id) INCLUDE (price);
CREATE INDEX products_low_stock_idx ON products (on_hand) WHERE on_hand < 5;
CREATE INDEX products_lower_name_idx ON products (lower(name));
--@ error 42P07
CREATE INDEX products_cat_idx ON products (price);
CREATE INDEX IF NOT EXISTS products_cat_idx ON products (price);
--@ error 42P17
CREATE INDEX products_bad_idx ON products (stock_total(price));
ANALYZE products;
EXPLAIN SELECT id, price FROM products WHERE category_id = 3 AND price > 50;
EXPLAIN SELECT id FROM products WHERE on_hand < 2;
EXPLAIN SELECT id, name FROM products WHERE lower(name) = 'item-0042';
UPDATE products SET serial_no = 100 WHERE id = 3003;
--@ error 23505
CREATE UNIQUE INDEX CONCURRENTLY products_serial_idx ON products (serial_no);
SELECT * FROM idx('products') ORDER BY name;
DROP INDEX CONCURRENTLY products_serial_idx;
UPDATE products SET serial_no = 4000 WHERE id = 3003;
CREATE UNIQUE INDEX CONCURRENTLY products_serial_idx ON products (serial_no) WITH (fillfactor = 80);
--@ error 23505
UPDATE products SET serial_no = 101 WHERE id = 3002;
SELECT relname, relfilenode FROM pg_class WHERE oid = 'products_serial_idx'::regclass;
REINDEX INDEX products_serial_idx;
SELECT relname, relfilenode FROM pg_class WHERE oid = 'products_serial_idx'::regclass;
REINDEX TABLE CONCURRENTLY products;
SELECT * FROM idx('products') ORDER BY name;
--@ error 2BP01
DROP INDEX products_pkey;
--@ error 2BP01
DROP INDEX products_name_key;
DROP INDEX products_low_stock_idx;

-- 12. Enum and domain types.
CREATE TYPE item_status AS ENUM ('new', 'active', 'retired');
UPDATE products SET status = 'retired' WHERE id % 250 = 0;
--@ error 42804
ALTER TABLE products ALTER COLUMN status TYPE item_status USING status::item_status;
ALTER TABLE products ALTER COLUMN status DROP DEFAULT;
--@ error 0A000
ALTER TABLE products ALTER COLUMN status TYPE item_status USING status::item_status;
DROP VIEW cheap_items CASCADE;
ALTER TABLE products ALTER COLUMN status TYPE item_status USING status::item_status,
                     ALTER COLUMN status SET DEFAULT 'new';
CALL mark('status to enum', 'products');
CREATE VIEW cheap_items AS
    SELECT id, name, price, on_hand, listed, status FROM products WHERE price < 10;
CREATE VIEW cheap_in_stock AS
    SELECT id, name, price AS unit_price FROM cheap_items WHERE on_hand > 0 AND status <> 'new';
SELECT pg_get_viewdef('cheap_in_stock'::regclass, true);
SELECT status, count(*) FROM products GROUP BY status ORDER BY status;
ALTER TYPE item_status ADD VALUE 'on_hold' BEFORE 'retired';
ALTER TYPE item_status ADD VALUE IF NOT EXISTS 'active';
--@ error 42710
ALTER TYPE item_status ADD VALUE 'active';
ALTER TYPE item_status RENAME VALUE 'retired' TO 'discontinued';
--@ error 22P02
UPDATE products SET status = 'retired' WHERE id = 1;
BEGIN;
ALTER TYPE item_status ADD VALUE 'archived';
--@ error 55P04
UPDATE products SET status = 'archived' WHERE id = 1;
ROLLBACK;
UPDATE products SET status = 'on_hold' WHERE id % 300 = 1;
SELECT enumlabel, enumsortorder FROM pg_enum
WHERE enumtypid = 'item_status'::regtype ORDER BY enumsortorder;
SELECT status, count(*) FROM products GROUP BY status ORDER BY status;

CREATE DOMAIN sku_t AS text CHECK (VALUE ~ '^[A-Z]{2}-[0-9]{4}$');
ALTER TABLE products ADD COLUMN sku sku_t;
UPDATE products SET sku = (ARRAY['AB', 'CD', 'EF'])[1 + id % 3] || '-' || lpad(id::text, 4, '0')
WHERE id <= 3000;
--@ error 23514
UPDATE products SET sku = 'bad' WHERE id = 1;
ALTER DOMAIN sku_t ADD CONSTRAINT sku_not_ef CHECK (VALUE NOT LIKE 'EF%') NOT VALID;
--@ error 23514
ALTER DOMAIN sku_t VALIDATE CONSTRAINT sku_not_ef;
UPDATE products SET sku = 'GH' || substr(sku, 3) WHERE sku LIKE 'EF%';
ALTER DOMAIN sku_t VALIDATE CONSTRAINT sku_not_ef;
ALTER DOMAIN sku_t SET DEFAULT 'ZZ-0000';
INSERT INTO products (id, name, price) VALUES (3004, 'item-3004', 2) RETURNING id, sku, status;
--@ error 23514
ALTER DOMAIN sku_t ADD CONSTRAINT sku_not_zz CHECK (VALUE NOT LIKE 'ZZ%');
SELECT conname, convalidated, pg_get_constraintdef(oid) FROM pg_constraint
WHERE contypid = 'sku_t'::regtype ORDER BY conname;
SELECT left(sku, 2), count(*) FROM products GROUP BY 1 ORDER BY 1;
--@ error 2BP01
DROP DOMAIN sku_t;

-- 13. Composite types.
CREATE TYPE dims AS (w numeric, h numeric);
ALTER TABLE products ADD COLUMN size dims;
UPDATE products SET size = ROW(id % 10, id % 7)::dims WHERE id % 100 = 0;
ALTER TYPE dims ADD ATTRIBUTE d numeric;
ALTER TYPE dims RENAME ATTRIBUTE w TO width CASCADE;
--@ error 0A000
ALTER TYPE dims ALTER ATTRIBUTE h TYPE int CASCADE;
UPDATE products SET size.d = 3 WHERE id = 100;
SELECT id, size, (size).width, (size).d FROM products
WHERE id % 100 = 0 AND id <= 500 ORDER BY id;

--@ snapshot

-- 14. Declarative partitioning: by range ...
CREATE TABLE sales (
    id         bigint NOT NULL,
    product_id int NOT NULL,
    sold_on    date NOT NULL,
    region     text NOT NULL,
    amount     numeric(10,2) NOT NULL
) PARTITION BY RANGE (sold_on);
CREATE TABLE sales_2024q1 PARTITION OF sales FOR VALUES FROM ('2024-01-01') TO ('2024-04-01');
CREATE TABLE sales_2024q2 PARTITION OF sales FOR VALUES FROM ('2024-04-01') TO ('2024-07-01');
CREATE INDEX sales_product_idx ON sales (product_id);
ALTER TABLE sales ADD PRIMARY KEY (id, sold_on);
INSERT INTO sales
SELECT g, 1 + (g * 17) % 3000, date '2024-01-01' + (g % 182),
       (ARRAY['north', 'south', 'east', 'west'])[1 + g % 4], (g % 50) + 0.25
FROM generate_series(1, 2000) g;
--@ error 23514
INSERT INTO sales VALUES (5000, 1, '2024-08-15', 'north', 1);
CREATE TABLE sales_default PARTITION OF sales DEFAULT;
INSERT INTO sales VALUES (5000, 1, '2024-08-15', 'north', 1), (5001, 2, '2023-12-31', 'south', 2);
CREATE TABLE sales_2024q3 (LIKE sales INCLUDING DEFAULTS INCLUDING CONSTRAINTS);
INSERT INTO sales_2024q3
SELECT 3000 + g, 1 + g, date '2024-07-01' + (g % 92), 'east', g FROM generate_series(1, 300) g;
--@ error 23514
ALTER TABLE sales ATTACH PARTITION sales_2024q3 FOR VALUES FROM ('2024-07-01') TO ('2024-10-01');
DELETE FROM sales WHERE id = 5000;
--@ error 42P17
CREATE TABLE sales_overlap PARTITION OF sales FOR VALUES FROM ('2024-06-01') TO ('2024-08-01');
INSERT INTO sales_2024q3 VALUES (3301, 1, '2024-12-01', 'west', 1);
--@ error 23514
ALTER TABLE sales ATTACH PARTITION sales_2024q3 FOR VALUES FROM ('2024-07-01') TO ('2024-10-01');
DELETE FROM sales_2024q3 WHERE id = 3301;
ALTER TABLE sales ATTACH PARTITION sales_2024q3 FOR VALUES FROM ('2024-07-01') TO ('2024-10-01');
SELECT * FROM idx('sales_2024q3') ORDER BY name;
UPDATE sales SET sold_on = '2024-05-05' WHERE id = 5001 RETURNING tableoid::regclass, id, sold_on;
UPDATE sales SET sold_on = sold_on + 100 WHERE id % 200 = 0 RETURNING tableoid::regclass, id, sold_on;
SELECT tableoid::regclass, count(*), min(sold_on), max(sold_on), sum(amount)
FROM sales GROUP BY 1 ORDER BY 1;
SELECT relid, parentrelid, isleaf, level FROM pg_partition_tree('sales') ORDER BY relid;
SELECT c.relname, c.relispartition, pg_get_expr(c.relpartbound, c.oid)
FROM pg_class c JOIN pg_inherits i ON i.inhrelid = c.oid
WHERE i.inhparent = 'sales'::regclass ORDER BY c.relname;
SELECT pg_get_partkeydef('sales'::regclass);
EXPLAIN (COSTS OFF) SELECT sum(amount) FROM sales WHERE sold_on BETWEEN '2024-02-01' AND '2024-02-29';
ALTER TABLE sales DETACH PARTITION sales_2024q1;
SELECT (SELECT count(*) FROM sales), (SELECT count(*) FROM sales_2024q1),
       (SELECT relispartition FROM pg_class WHERE oid = 'sales_2024q1'::regclass);
--@ error 23514
INSERT INTO sales_2024q2 VALUES (9999, 1, '2024-01-15', 'north', 1);
ALTER TABLE sales_2024q1 SET SCHEMA archive;

-- ... by list ...
CREATE TABLE regions_sales (region text NOT NULL, total numeric) PARTITION BY LIST (region);
CREATE TABLE regions_ns PARTITION OF regions_sales FOR VALUES IN ('north', 'south');
CREATE TABLE regions_ew PARTITION OF regions_sales FOR VALUES IN ('east', 'west');
INSERT INTO regions_sales SELECT region, sum(amount) FROM sales GROUP BY region;
--@ error 23514
INSERT INTO regions_sales VALUES ('central', 1);
--@ error 42P17
CREATE TABLE regions_n2 PARTITION OF regions_sales FOR VALUES IN ('north');
UPDATE regions_sales SET region = 'east' WHERE region = 'north' RETURNING tableoid::regclass, region;
SELECT tableoid::regclass, region, total FROM regions_sales ORDER BY region, total;

-- ... and by hash.
CREATE TABLE events (id int NOT NULL, kind text) PARTITION BY HASH (id);
CREATE TABLE events_0 PARTITION OF events FOR VALUES WITH (MODULUS 4, REMAINDER 0);
CREATE TABLE events_1 PARTITION OF events FOR VALUES WITH (MODULUS 4, REMAINDER 1);
CREATE TABLE events_2 PARTITION OF events FOR VALUES WITH (MODULUS 4, REMAINDER 2);
--@ error 23514
INSERT INTO events SELECT g, 'k' || g % 3 FROM generate_series(1, 1000) g;
CREATE TABLE events_3 PARTITION OF events FOR VALUES WITH (MODULUS 4, REMAINDER 3);
--@ error 42P17
CREATE TABLE events_bad PARTITION OF events FOR VALUES WITH (MODULUS 3, REMAINDER 0);
INSERT INTO events SELECT g, 'k' || g % 3 FROM generate_series(1, 1000) g;
SELECT tableoid::regclass, count(*), min(id), sum(id) FROM events GROUP BY 1 ORDER BY 1;

-- 15. Table inheritance.
CREATE TABLE notes (id int, body text);
CREATE TABLE product_notes (product_id int REFERENCES products) INHERITS (notes);
INSERT INTO notes SELECT g, 'general ' || g FROM generate_series(1, 5) g;
INSERT INTO product_notes SELECT g, 'about ' || g, g * 3 FROM generate_series(6, 10) g;
ALTER TABLE notes ADD COLUMN noted_on date DEFAULT '2024-03-01',
                  ADD CONSTRAINT body_present CHECK (body <> '');
SELECT tableoid::regclass, * FROM notes ORDER BY id;
SELECT id FROM ONLY notes ORDER BY id;
SELECT attname, attinhcount, attislocal FROM pg_attribute
WHERE attrelid = 'product_notes'::regclass AND attnum > 0 ORDER BY attnum;
SELECT conname, coninhcount, conislocal FROM pg_constraint
WHERE conrelid = 'product_notes'::regclass ORDER BY conname;
--@ error 42P16
ALTER TABLE product_notes DROP COLUMN body;
--@ error 42P16
ALTER TABLE product_notes DROP CONSTRAINT body_present;
--@ error 23514
INSERT INTO product_notes VALUES (11, '', 1, '2024-01-01');
ALTER TABLE product_notes NO INHERIT notes;
SELECT attname, attinhcount, attislocal FROM pg_attribute
WHERE attrelid = 'product_notes'::regclass AND attnum > 0 ORDER BY attnum;
SELECT tableoid::regclass, id, body FROM notes ORDER BY id;
ALTER TABLE product_notes INHERIT notes;

-- 16. Schemas and search_path.
ALTER TABLE notes SET SCHEMA archive;
--@ error 42P01
SELECT count(*) FROM notes;
SET search_path = app, archive, public;
SELECT count(*) FROM notes;
CREATE TABLE archive.products (id int PRIMARY KEY, retired_on date);
SELECT 'products'::regclass::oid = 'app.products'::regclass::oid AS app_first;
SET search_path = archive, app, public;
SELECT 'products'::regclass::oid = 'archive.products'::regclass::oid AS archive_first,
       'cheap_in_stock'::regclass, 'sales_2024q1'::regclass;
SELECT pg_get_viewdef('app.cheap_in_stock'::regclass, true);
SET search_path = nosuch;
--@ error 3F000
CREATE TABLE lost (x int);
SET search_path = app, public;
SELECT n.nspname, c.relname, c.relkind FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = 'archive' ORDER BY c.relname;

-- 17. Comments and storage parameters.
COMMENT ON TABLE products IS 'Everything we sell';
COMMENT ON COLUMN products.on_hand IS 'Units in the warehouse';
COMMENT ON CONSTRAINT on_hand_nonneg ON products IS 'No negative stock';
COMMENT ON VIEW cheap_in_stock IS 'Cheap and available';
COMMENT ON SCHEMA archive IS 'Old things';
COMMENT ON TYPE item_status IS 'Lifecycle';
SELECT pg_describe_object(classoid, objoid, objsubid), description
FROM pg_description WHERE objoid >= 16384 ORDER BY 1;
ALTER TABLE products SET (fillfactor = 70, autovacuum_enabled = false, toast.autovacuum_enabled = false);
--@ error 22023
ALTER TABLE products SET (fillfactor = 5);
--@ error 22023
ALTER TABLE products SET (no_such_option = 1);
ALTER INDEX products_serial_idx SET (fillfactor = 60);
ALTER TABLE products ALTER COLUMN name SET STATISTICS 500,
                     ALTER COLUMN on_hand SET (n_distinct = 50),
                     ALTER COLUMN name SET STORAGE EXTERNAL;
SELECT relname, reloptions FROM pg_class
WHERE relnamespace = 'app'::regnamespace AND reloptions IS NOT NULL ORDER BY relname;
SELECT attname, attstattarget, attoptions, attstorage FROM pg_attribute
WHERE attrelid = 'products'::regclass AND attname IN ('name', 'on_hand') ORDER BY attname;
VACUUM FULL products;
CALL mark('vacuum full', 'products');
SELECT relpages, reltuples FROM pg_class WHERE oid = 'products'::regclass;
ALTER TABLE products RESET (autovacuum_enabled);
SELECT reloptions FROM pg_class WHERE oid = 'products'::regclass;

-- 18. TRUNCATE ... RESTART IDENTITY CASCADE.
--@ error 0A000
TRUNCATE suppliers;
TRUNCATE suppliers RESTART IDENTITY CASCADE;
SELECT (SELECT count(*) FROM suppliers), (SELECT count(*) FROM deliveries);
SELECT sequencename, last_value FROM pg_sequences WHERE schemaname = 'app' ORDER BY sequencename;
INSERT INTO suppliers (name) VALUES ('fresh start') RETURNING id;
INSERT INTO deliveries (supplier_id, product_id, units) VALUES (10, 1, 4) RETURNING id;

-- 19. Temporary and unlogged tables.
CREATE TEMP TABLE scratch (id int PRIMARY KEY, v text) ON COMMIT DELETE ROWS;
BEGIN;
INSERT INTO scratch VALUES (1, 'a'), (2, 'b');
SELECT * FROM scratch ORDER BY id;
COMMIT;
SELECT count(*) FROM scratch;
--@ error 42P16
CREATE TABLE perm_ref (id int REFERENCES scratch);
CREATE UNLOGGED TABLE staging (id int PRIMARY KEY, payload text);
INSERT INTO staging SELECT g, repeat('x', g % 20) FROM generate_series(1, 200) g;
SELECT relname, relpersistence FROM pg_class
WHERE relname IN ('staging', 'staging_pkey', 'products', 'scratch') ORDER BY relname;
ALTER TABLE staging SET LOGGED;
SELECT relname, relpersistence FROM pg_class
WHERE relname IN ('staging', 'staging_pkey') ORDER BY relname;
ALTER TABLE staging SET UNLOGGED;

-- 20. CREATE TABLE AS and LIKE.
CREATE TABLE top_products AS
    SELECT id, name, price, on_hand, status FROM products WHERE price > 110 ORDER BY id;
SELECT * FROM cols('top_products') ORDER BY num;
SELECT count(*), min(id), max(id), sum(price) FROM top_products;
CREATE TABLE products_shape (LIKE products INCLUDING ALL);
SELECT * FROM cols('products_shape') ORDER BY num;
SELECT * FROM cons('products_shape') ORDER BY name;
SELECT * FROM idx('products_shape') ORDER BY name;
SELECT obj_description(oid, 'pg_class'), reloptions FROM pg_class WHERE oid = 'products_shape'::regclass;
--@ error 42P07
CREATE TABLE top_products AS SELECT 1;
CREATE TABLE IF NOT EXISTS top_products AS SELECT 1;

-- 21. DDL in a transaction that is rolled back leaves no trace.
BEGIN;
ALTER TABLE products ADD COLUMN temp_col int DEFAULT 1;
ALTER TABLE products RENAME COLUMN price TO cost;
DROP VIEW cheap_in_stock;
CREATE TABLE doomed (x int);
TRUNCATE bookings;
SELECT (SELECT count(*) FROM bookings), to_regclass('doomed'), to_regclass('cheap_in_stock');
ROLLBACK;
SELECT (SELECT count(*) FROM bookings), to_regclass('doomed'), to_regclass('cheap_in_stock');
SELECT * FROM cols('products') ORDER BY num;
BEGIN;
ALTER TABLE products ADD COLUMN keep_me int DEFAULT 7;
SAVEPOINT s1;
--@ error 42701
ALTER TABLE products ADD COLUMN keep_me int;
ROLLBACK TO SAVEPOINT s1;
ALTER TABLE products ADD COLUMN drop_me int;
SAVEPOINT s2;
ALTER TABLE products DROP COLUMN drop_me;
ROLLBACK TO SAVEPOINT s2;
COMMIT;
SELECT keep_me, drop_me FROM products WHERE id = 1;
SELECT step, what, filenode <> lag(filenode) OVER (ORDER BY step) AS rewritten
FROM public.rewrites ORDER BY step;

-- 22. Taking most of it apart again.
--@ error 2BP01
DROP TABLE products;
--@ error 2BP01
DROP TYPE item_status;
DROP FUNCTION stock_total(numeric);
--@ error 42883
DROP FUNCTION stock_total(numeric);
--@ error 2BP01
DROP FUNCTION log_price();
DROP TRIGGER items_price_log ON products;
DROP FUNCTION log_price();
DROP TABLE products_shape, top_products;
DROP TABLE events;
ALTER TABLE products DROP COLUMN size, DROP COLUMN drop_me, DROP COLUMN keep_me;
DROP TYPE dims;
DROP SCHEMA archive CASCADE;
DROP TABLE categories CASCADE;
ALTER TABLE products DROP CONSTRAINT price_cap,
                     ALTER COLUMN stock_value DROP EXPRESSION;
SELECT * FROM cols('products') ORDER BY num;
SELECT * FROM cons('products') ORDER BY name;
SELECT n.nspname, c.relname, c.relkind, c.relnatts, c.relchecks, c.relhastriggers
FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname IN ('app', 'archive', 'public') AND c.relkind IN ('r', 'p', 'v', 'S', 'i', 'I')
ORDER BY n.nspname, c.relname;
SELECT * FROM deps_on('products') ORDER BY 1, 2, 3;
SELECT count(*), sum(price), sum(on_hand), sum(stock_value), count(DISTINCT sku), count(category_id)
FROM products;
SELECT id, name, price, on_hand, status, listed, serial_no, stock_value, label, sku, category_id
FROM products WHERE id % 750 = 0 OR id > 3000 ORDER BY id;
