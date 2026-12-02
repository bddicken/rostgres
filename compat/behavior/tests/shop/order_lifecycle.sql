-- A day in the life of the shop's order system.
--
-- The morning is reads: lookups by key, order histories, joins over every
-- table, filters on the jsonb, array and enum columns.  Then the writes of a
-- working day: orders placed in transactions (one with savepoints, one that
-- fails and rolls back), restocking by upsert and MERGE, shipping by UPDATE
-- ... FROM, cleanup by DELETE ... USING.  Every constraint the fixture
-- declares is broken once on purpose.  In the afternoon the schema grows:
-- shipments, an audit table fed by PL/pgSQL triggers, new columns and
-- indexes.  In the evening old orders are archived away in bulk and the
-- tables vacuumed.  After each change, reads that show exactly what changed.
--@ include fixtures/shop.sql

------------------------------------------------------------------------------
-- Morning: reads.
------------------------------------------------------------------------------

SELECT id, email, name, country, signed_up, credit, tags, profile
FROM customers WHERE email = 'user42@example.com';

--@ bind user137@example.com
SELECT id, name, country, signed_up, credit, tags, profile FROM customers WHERE email = $1;

-- Customer 42's order history, with totals per order.
SELECT o.id, o.status, o.placed_at, o.shipped_at, count(*) AS lines,
       sum(oi.quantity) AS units, sum(oi.quantity * oi.unit_price) AS total
FROM orders o JOIN order_items oi ON oi.order_id = o.id
WHERE o.customer_id = 42
GROUP BY o.id
ORDER BY o.placed_at, o.id;

-- One order in full.
SELECT oi.line_no, p.sku, p.name, c.name AS category, oi.quantity, oi.unit_price,
       oi.quantity * oi.unit_price AS amount, p.attrs ->> 'color' AS color, p.weight_kg
FROM order_items oi
     JOIN products p ON p.id = oi.product_id
     JOIN categories c ON c.id = p.category_id
WHERE oi.order_id = 1234
ORDER BY oi.line_no;

--@ bind 1234
SELECT o.id, cu.email, cu.country, o.status, o.placed_at, o.shipped_at,
       o.shipped_at - o.placed_at AS took, o.note
FROM orders o JOIN customers cu ON cu.id = o.customer_id
WHERE o.id = $1;

-- The category tree, with the products in each.
WITH RECURSIVE tree AS (
    SELECT id, name, parent_id, name AS path, 0 AS depth
    FROM categories WHERE parent_id IS NULL
    UNION ALL
    SELECT c.id, c.name, c.parent_id, t.path || ' > ' || c.name, t.depth + 1
    FROM categories c JOIN tree t ON c.parent_id = t.id
)
SELECT t.path, t.depth, count(p.id) AS products, min(p.price), max(p.price),
       count(*) FILTER (WHERE p.discontinued) AS discontinued
FROM tree t LEFT JOIN products p ON p.category_id = t.id
GROUP BY t.path, t.depth
ORDER BY t.path;

-- Newsletter readers of Japanese, 70 and older.
SELECT id, name, profile -> 'age' AS age, profile -> 'langs' AS langs, profile ->> 'newsletter' AS nl
FROM customers
WHERE profile @> '{"newsletter": true, "langs": ["ja"]}' AND (profile ->> 'age')::int >= 70
ORDER BY id;

-- Customers without a profile, per country, and the ones that have one.
SELECT country, count(*) FILTER (WHERE profile IS NULL) AS no_profile,
       count(*) FILTER (WHERE profile ? 'newsletter') AS with_profile,
       round(avg((profile ->> 'age')::int), 2) AS avg_age
FROM customers GROUP BY country ORDER BY country;

-- Highly rated products still on sale.
SELECT id, sku, price, attrs
FROM products
WHERE attrs @? '$.rating ? (@ >= 4.8)' AND NOT discontinued
ORDER BY id;

-- Tags.
SELECT country,
       count(*) FILTER (WHERE 'vip' = ANY (tags)) AS vip,
       count(*) FILTER (WHERE tags && '{wholesale}') AS wholesale,
       count(*) FILTER (WHERE cardinality(tags) = 0) AS plain,
       sum(credit) AS credit
FROM customers GROUP BY country ORDER BY country;

SELECT id, name, tags, array_to_string(tags, '|') AS joined, credit
FROM customers WHERE tags @> '{net30}' AND id < 60 ORDER BY id;

-- The enum orders by its declaration, not by its labels.
SELECT enum_range(NULL::order_status), 'paid'::order_status < 'shipped', 'new' > 'cancelled'::order_status;

SELECT status, count(*), min(id), max(id), count(shipped_at) AS with_ship_date,
       count(note) AS with_note
FROM orders WHERE status BETWEEN 'paid' AND 'delivered'
GROUP BY status ORDER BY status;

-- What needs restocking.
SELECT p.id, p.sku, i.on_hand, i.reorder_at, p.discontinued
FROM inventory i JOIN products p ON p.id = i.product_id
WHERE i.on_hand < i.reorder_at
ORDER BY i.on_hand, p.id;

-- The best sellers of the first quarter.
SELECT p.id, p.name, sum(oi.quantity) AS units, sum(oi.quantity * oi.unit_price) AS revenue
FROM order_items oi
     JOIN orders o ON o.id = oi.order_id
     JOIN products p ON p.id = oi.product_id
WHERE o.placed_at >= '2025-01-01' AND o.placed_at < '2025-04-01' AND o.status <> 'cancelled'
GROUP BY p.id
ORDER BY revenue DESC, p.id
LIMIT 10;

-- The best customers, ranked.
SELECT customer_id, spent, rank() OVER (ORDER BY spent DESC) AS rank,
       spent - lead(spent) OVER (ORDER BY spent DESC, customer_id) AS ahead_by
FROM (SELECT o.customer_id, sum(oi.quantity * oi.unit_price) AS spent
      FROM orders o JOIN order_items oi ON oi.order_id = o.id
      WHERE o.status IN ('paid', 'shipped', 'delivered')
      GROUP BY o.customer_id) s
ORDER BY spent DESC, customer_id
LIMIT 8;

--@ binary
SELECT o.id, o.customer_id, o.status, o.placed_at, o.shipped_at, c.tags, c.profile, c.credit,
       (SELECT sum(quantity * unit_price) FROM order_items WHERE order_id = o.id) AS total
FROM orders o JOIN customers c ON c.id = o.customer_id
WHERE o.id BETWEEN 100 AND 107
ORDER BY o.id;

------------------------------------------------------------------------------
-- A shopping cart, checked out into an order.
------------------------------------------------------------------------------

CREATE TABLE carts (
    customer_id int NOT NULL REFERENCES customers,
    product_id  int NOT NULL REFERENCES products,
    quantity    int NOT NULL CHECK (quantity > 0),
    PRIMARY KEY (customer_id, product_id)
);

INSERT INTO carts VALUES (42, 1, 2), (42, 2, 1), (42, 10, 3), (137, 20, 1), (300, 31, 4);

-- Adding the same product again raises the quantity.
INSERT INTO carts VALUES (42, 2, 1), (300, 32, 1)
ON CONFLICT (customer_id, product_id) DO UPDATE SET quantity = carts.quantity + EXCLUDED.quantity
RETURNING customer_id, product_id, quantity;

SELECT c.customer_id, c.product_id, p.name, c.quantity, p.price, c.quantity * p.price AS amount
FROM carts c JOIN products p ON p.id = c.product_id
ORDER BY c.customer_id, c.product_id;

BEGIN;
INSERT INTO orders (customer_id, placed_at, note)
VALUES (42, '2026-01-05 09:00:00+00', 'checked out from cart')
RETURNING id, customer_id, status, placed_at, shipped_at, note;
INSERT INTO order_items (order_id, line_no, product_id, quantity, unit_price)
SELECT currval('orders_id_seq'), row_number() OVER (ORDER BY c.product_id), c.product_id, c.quantity, p.price
FROM carts c JOIN products p ON p.id = c.product_id
WHERE c.customer_id = 42
RETURNING order_id, line_no, product_id, quantity, unit_price;
WITH taken AS (
    UPDATE inventory i SET on_hand = i.on_hand - oi.quantity
    FROM order_items oi
    WHERE oi.order_id = currval('orders_id_seq') AND i.product_id = oi.product_id
    RETURNING i.product_id, i.on_hand, oi.quantity
)
SELECT * FROM taken ORDER BY product_id;
DELETE FROM carts WHERE customer_id = 42 RETURNING product_id, quantity;
UPDATE customers SET credit = credit + 5.00 WHERE id = 42 RETURNING id, credit;
COMMIT;

SELECT o.id, o.status, o.note, count(*) AS lines, sum(oi.quantity) AS units,
       sum(oi.quantity * oi.unit_price) AS total
FROM orders o JOIN order_items oi ON oi.order_id = o.id
WHERE o.id > 4000
GROUP BY o.id ORDER BY o.id;

SELECT product_id, on_hand, reorder_at FROM inventory WHERE product_id IN (1, 2, 10) ORDER BY product_id;

SELECT customer_id, product_id, quantity FROM carts ORDER BY customer_id, product_id;

------------------------------------------------------------------------------
-- An order put together with savepoints.
------------------------------------------------------------------------------

BEGIN;
INSERT INTO orders (customer_id, placed_at) VALUES (137, '2026-01-05 09:30:00+00') RETURNING id, status;
SAVEPOINT line1;
INSERT INTO order_items
SELECT currval('orders_id_seq'), 1, id, 2, price FROM products WHERE id = 20
RETURNING *;
SAVEPOINT line2;
--@ error 23514
INSERT INTO order_items VALUES (currval('orders_id_seq'), 2, 21, 0, 9.99);
--@ error 25P02
SELECT line_no FROM order_items WHERE order_id = currval('orders_id_seq');
ROLLBACK TO SAVEPOINT line2;
INSERT INTO order_items
SELECT currval('orders_id_seq'), 2, id, 1, price FROM products WHERE id = 21
RETURNING *;
SAVEPOINT line3;
INSERT INTO order_items
SELECT currval('orders_id_seq'), 3, id, 4, price FROM products WHERE id = 22
RETURNING *;
-- The customer changes their mind about the third line.
ROLLBACK TO SAVEPOINT line3;
RELEASE SAVEPOINT line1;
SELECT line_no, product_id, quantity, unit_price FROM order_items
WHERE order_id = currval('orders_id_seq') ORDER BY line_no;
DELETE FROM carts WHERE customer_id = 137;
COMMIT;

-- An order that fails as a whole: its identity value is gone with it.
BEGIN;
INSERT INTO orders (customer_id, placed_at) VALUES (200, '2026-01-05 10:00:00+00') RETURNING id;
--@ error 23503
INSERT INTO order_items VALUES (currval('orders_id_seq'), 1, 999, 1, 1.00);
--@ error 25P02
INSERT INTO order_items VALUES (currval('orders_id_seq'), 1, 5, 1, 1.00);
COMMIT;

--@ bind 300 '2026-01-05 10:15:00+00' 'leave at the door'
INSERT INTO orders (customer_id, placed_at, note) VALUES ($1, $2, $3)
RETURNING id, customer_id, status, placed_at, note;

-- A reorder: the lines of order 1234 at today's prices.
INSERT INTO order_items (order_id, line_no, product_id, quantity, unit_price)
SELECT currval('orders_id_seq'), oi.line_no, oi.product_id, oi.quantity, p.price
FROM order_items oi JOIN products p ON p.id = oi.product_id
WHERE oi.order_id = 1234
ORDER BY oi.line_no
RETURNING *;

SELECT o.id, o.customer_id, o.status, o.placed_at, o.note,
       array_agg(oi.product_id ORDER BY oi.line_no) AS products,
       sum(oi.quantity * oi.unit_price) AS total
FROM orders o LEFT JOIN order_items oi ON oi.order_id = o.id
WHERE o.id > 4000
GROUP BY o.id ORDER BY o.id;

SELECT last_value, is_called FROM orders_id_seq;

------------------------------------------------------------------------------
-- Restocking: new products, upserts, a delivery file and a MERGE.
------------------------------------------------------------------------------

INSERT INTO products (id, sku, name, category_id, price, weight_kg, attrs)
VALUES (201, 'SKU-00201', 'Trail Lantern', 10, 34.50, 0.8, '{"color": "green", "rating": 4.6}'),
       (202, 'SKU-00202', 'Clip-on Bell', 11, 6.25, 0.1, '{"color": "black"}'),
       (203, 'SKU-00203', 'Pour-over Kettle', 8, 42.00, NULL, '{"color": "red", "rating": 4.9}')
RETURNING id, sku, price, weight_kg, attrs, discontinued;

INSERT INTO inventory VALUES (201, 40, 10), (3, 25, 0), (7, 30, 0)
ON CONFLICT (product_id) DO UPDATE SET on_hand = inventory.on_hand + EXCLUDED.on_hand
RETURNING product_id, on_hand, reorder_at, xmax = 0 AS inserted;

INSERT INTO inventory VALUES (202, 15, 5), (1, 999, 999)
ON CONFLICT DO NOTHING
RETURNING *;

INSERT INTO inventory AS i VALUES (2, 500, 50), (4, 500, 50)
ON CONFLICT (product_id) DO UPDATE SET reorder_at = EXCLUDED.reorder_at
WHERE i.on_hand < 100
RETURNING i.*;

--@ error 21000
INSERT INTO inventory VALUES (5, 1, 1), (5, 2, 2)
ON CONFLICT (product_id) DO UPDATE SET on_hand = EXCLUDED.on_hand;

SELECT product_id, on_hand, reorder_at FROM inventory
WHERE product_id IN (1, 2, 3, 4, 5, 7, 201, 202, 203) ORDER BY product_id;

-- A customer who signs up again keeps their row; the identity value is spent anyway.
INSERT INTO customers (email, name, country, signed_up)
VALUES ('user7@example.com', 'Seven Again', 'DE', '2026-01-05 08:00:00+00')
ON CONFLICT (email) DO UPDATE SET name = EXCLUDED.name, tags = array_append(customers.tags, 'returning')
RETURNING id, email, name, country, tags;

INSERT INTO customers (email, name, country, signed_up, profile)
VALUES ('walkin@example.com', 'Walk In', 'GB', '2026-01-05 08:05:00+00', '{"newsletter": false}')
RETURNING id, email, credit, tags, profile;

SELECT id, email, name, country, signed_up, credit, tags FROM customers WHERE id IN (7, 500, 501, 502) ORDER BY id;

-- The delivery file of the day.
CREATE TABLE restock (sku text PRIMARY KEY, received int NOT NULL, new_reorder_at int);

COPY restock (sku, received, new_reorder_at) FROM STDIN;
SKU-00007	12	\N
SKU-00011	30	25
SKU-00046	50	\N
SKU-00100	8	\N
SKU-00150	0	40
SKU-00203	9	\N
\.

WITH r AS (
    UPDATE inventory i
    SET on_hand = i.on_hand + r.received, reorder_at = coalesce(r.new_reorder_at, i.reorder_at)
    FROM restock r JOIN products p ON p.sku = r.sku
    WHERE i.product_id = p.id
    RETURNING p.sku, i.product_id, i.on_hand, i.reorder_at
)
SELECT * FROM r ORDER BY sku;

-- SKU-00203 has no inventory row yet, so the update above passed it by.
SELECT r.sku, r.received, i.on_hand
FROM restock r JOIN products p ON p.sku = r.sku LEFT JOIN inventory i ON i.product_id = p.id
ORDER BY r.sku;

DROP TABLE restock;

-- MERGE: discontinued products leave the inventory, others are topped up,
-- new ones arrive, and the tail end of the catalogue is marked for review.
MERGE INTO inventory i
USING (SELECT p.id, p.discontinued, v.qty
       FROM (VALUES (1, 20), (46, 0), (69, 0), (203, 12), (12, 8)) v(id, qty)
            JOIN products p USING (id)) s
ON i.product_id = s.id
WHEN MATCHED AND s.discontinued THEN DELETE
WHEN MATCHED THEN UPDATE SET on_hand = i.on_hand + s.qty
WHEN NOT MATCHED THEN INSERT VALUES (s.id, s.qty, 5)
WHEN NOT MATCHED BY SOURCE AND i.product_id BETWEEN 195 AND 200 THEN UPDATE SET reorder_at = 0
RETURNING merge_action(), s.id, i.product_id, i.on_hand, i.reorder_at;

SELECT product_id, on_hand, reorder_at FROM inventory
WHERE product_id IN (1, 12, 46, 69, 203) OR product_id BETWEEN 194 AND 202
ORDER BY product_id;

SELECT count(*), sum(on_hand), sum(reorder_at) FROM inventory;

------------------------------------------------------------------------------
-- Shipping, price changes and promotions.
------------------------------------------------------------------------------

WITH shipped AS (
    UPDATE orders o
    SET status = 'shipped', shipped_at = o.placed_at + interval '36 hours'
    FROM customers c
    WHERE c.id = o.customer_id AND c.country = 'JP' AND o.status = 'paid'
      AND o.placed_at < '2025-02-01'
    RETURNING o.id, c.email, o.placed_at, o.shipped_at
)
SELECT * FROM shipped ORDER BY id;

SELECT o.status, count(*), count(*) FILTER (WHERE o.shipped_at - o.placed_at = interval '36 hours') AS express
FROM orders o JOIN customers c ON c.id = o.customer_id
WHERE c.country = 'JP' AND o.placed_at < '2025-02-01'
GROUP BY o.status ORDER BY o.status;

UPDATE products SET price = round(price * 1.08, 2)
WHERE category_id = 6 AND NOT discontinued AND price < 150
RETURNING id, sku, price;

-- Old order lines keep the price they were sold at.
SELECT oi.order_id, oi.line_no, oi.product_id, oi.unit_price AS sold_at, p.price AS now
FROM order_items oi JOIN products p ON p.id = oi.product_id
WHERE p.category_id = 6 AND p.price < 165 AND oi.order_id < 60
ORDER BY oi.order_id, oi.line_no;

WITH promo AS (
    UPDATE customers
    SET credit = credit + 10,
        profile = jsonb_set(coalesce(profile, '{}'), '{promo}', '"winter"')
    WHERE 'vip' = ANY (tags) AND country = 'GB'
    RETURNING id, credit, profile
)
SELECT * FROM promo ORDER BY id;

SELECT count(*), sum(credit), min(id), max(id) FROM customers WHERE profile ->> 'promo' = 'winter';

--@ bind 1 '15.00'
UPDATE customers SET credit = credit + $2::numeric WHERE id = $1 RETURNING id, credit;

------------------------------------------------------------------------------
-- Cleanup: cancelled orders, a dropped order line, a withdrawn product.
------------------------------------------------------------------------------

SELECT count(*) AS orders, sum((SELECT count(*) FROM order_items WHERE order_id = o.id)) AS lines
FROM orders o JOIN customers c ON c.id = o.customer_id
WHERE o.status = 'cancelled' AND c.country = 'BR' AND o.placed_at < '2025-03-01';

WITH gone AS (
    DELETE FROM orders o
    USING customers c
    WHERE c.id = o.customer_id AND o.status = 'cancelled' AND c.country = 'BR'
      AND o.placed_at < '2025-03-01'
    RETURNING o.id, c.name, o.placed_at
)
SELECT * FROM gone ORDER BY id;

-- Their lines went with them.
SELECT count(*) FROM order_items oi WHERE NOT EXISTS (SELECT FROM orders o WHERE o.id = oi.order_id);
SELECT status, count(*) FROM orders GROUP BY status ORDER BY status;
SELECT count(*), sum(quantity), sum(quantity * unit_price) FROM order_items;

DELETE FROM order_items
WHERE order_id = 4004 AND line_no = (SELECT max(line_no) FROM order_items WHERE order_id = 4004)
RETURNING *;

-- A product nobody bought can go, and its inventory goes with it.
DELETE FROM products WHERE id = 202 RETURNING id, sku;
SELECT product_id FROM inventory WHERE product_id > 200 ORDER BY product_id;

-- One that was sold cannot.
--@ error 23503
DELETE FROM products WHERE id = 1;

--@ error 23503
DELETE FROM customers WHERE id = 42;

--@ error 23503
DELETE FROM categories WHERE id = 7;

------------------------------------------------------------------------------
-- Every constraint, broken once.
------------------------------------------------------------------------------

--@ error 23505
INSERT INTO customers (email, name, country, signed_up)
VALUES ('user1@example.com', 'Dup', 'US', '2026-01-05');

--@ error 23505
UPDATE products SET sku = 'SKU-00001' WHERE id = 2;

--@ error 23505
INSERT INTO order_items VALUES (4001, 1, 5, 1, 1.00);

--@ error 23503
INSERT INTO orders (customer_id, placed_at) VALUES (9999, '2026-01-05');

--@ error 23503
UPDATE products SET category_id = 99 WHERE id = 1;

--@ error 23514
UPDATE customers SET credit = credit - 1000 WHERE id = 3;

--@ error 23514
INSERT INTO products (id, sku, name, category_id, price) VALUES (300, 'SKU-00300', 'Free', 5, 0);

--@ error 23514
UPDATE orders SET shipped_at = placed_at - interval '1 day' WHERE id = 10;

--@ error 23514
UPDATE inventory SET on_hand = on_hand - 1000 WHERE product_id = 3;

--@ error 23502
INSERT INTO customers (email, name, country, signed_up)
VALUES ('nobody@example.com', NULL, 'US', '2026-01-05');

--@ error 23502
UPDATE orders SET placed_at = NULL WHERE id = 11;

--@ error 22P02
UPDATE orders SET status = 'lost' WHERE id = 1;

--@ error 22P02
--@ bind 1 lost
UPDATE orders SET status = $2 WHERE id = $1;

--@ error 22P02
UPDATE customers SET profile = '{"age": 40,}' WHERE id = 3;

--@ error 22001
INSERT INTO customers (email, name, country, signed_up)
VALUES ('usa@example.com', 'Too Long', 'USA', '2026-01-05');

--@ error 22003
UPDATE products SET price = 123456789.99 WHERE id = 5;

--@ error 22003
INSERT INTO order_items VALUES (4001, 9, 5, 3000000000, 1.00);

--@ error 428C9
INSERT INTO customers (id, email, name, country, signed_up)
VALUES (9000, 'x@example.com', 'X', 'US', '2026-01-05');

--@ error 428C9
UPDATE customers SET id = 9000 WHERE id = 3;

-- OVERRIDING SYSTEM VALUE is the way past GENERATED ALWAYS.
INSERT INTO customers (id, email, name, country, signed_up)
OVERRIDING SYSTEM VALUE VALUES (9000, 'staff@example.com', 'Staff', 'US', '2026-01-05')
RETURNING id, email;

-- None of the failures left a trace; the sequences moved all the same.
SELECT (SELECT last_value FROM customers_id_seq) AS customer_seq,
       (SELECT last_value FROM orders_id_seq) AS order_seq,
       (SELECT max(id) FROM customers) AS max_customer,
       (SELECT max(id) FROM orders) AS max_order,
       (SELECT credit FROM customers WHERE id = 3) AS credit3,
       (SELECT price FROM products WHERE id = 5) AS price5,
       (SELECT on_hand FROM inventory WHERE product_id = 3) AS stock3;

------------------------------------------------------------------------------
-- Afternoon: the schema grows.
------------------------------------------------------------------------------

CREATE TABLE shipments (
    id         bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    order_id   bigint NOT NULL UNIQUE REFERENCES orders ON DELETE CASCADE,
    carrier    text NOT NULL CHECK (carrier IN ('ups', 'dhl', 'post')),
    tracking   text,
    handed_at  timestamptz NOT NULL
);

CREATE TABLE order_audit (
    seq        bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    order_id   bigint NOT NULL,
    old_status order_status,
    new_status order_status,
    changed_by name NOT NULL DEFAULT current_user
);

CREATE FUNCTION orders_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.status = 'delivered' AND NEW.status IS DISTINCT FROM 'delivered' THEN
        RAISE EXCEPTION 'order % is already delivered', OLD.id
            USING DETAIL = format('status would become %s', NEW.status),
                  HINT = 'Open a return instead.';
    END IF;
    IF NEW.status = 'shipped' AND NEW.shipped_at IS NULL THEN
        NEW.shipped_at := NEW.placed_at + interval '1 day';
    END IF;
    RETURN NEW;
END
$$;

CREATE FUNCTION orders_audit() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO order_audit (order_id, old_status, new_status)
    VALUES (OLD.id, OLD.status, NEW.status);
    RETURN NULL;
END
$$;

CREATE FUNCTION shipment_placed() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    n int;
BEGIN
    UPDATE orders SET status = 'shipped', shipped_at = NEW.handed_at
    WHERE id = NEW.order_id AND status IN ('new', 'paid');
    GET DIAGNOSTICS n = ROW_COUNT;
    IF n = 0 THEN
        RAISE NOTICE 'order % was not waiting to ship', NEW.order_id;
    END IF;
    RETURN NEW;
END
$$;

CREATE FUNCTION orders_removed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE NOTICE 'removed % orders, ids % to %',
        (SELECT count(*) FROM gone), (SELECT min(id) FROM gone), (SELECT max(id) FROM gone);
    RETURN NULL;
END
$$;

CREATE TRIGGER orders_guard BEFORE UPDATE OF status ON orders
    FOR EACH ROW EXECUTE FUNCTION orders_guard();
CREATE TRIGGER orders_audit AFTER UPDATE OF status ON orders
    FOR EACH ROW WHEN (OLD.status IS DISTINCT FROM NEW.status) EXECUTE FUNCTION orders_audit();
CREATE TRIGGER shipment_placed AFTER INSERT ON shipments
    FOR EACH ROW EXECUTE FUNCTION shipment_placed();
CREATE TRIGGER orders_removed AFTER DELETE ON orders
    REFERENCING OLD TABLE AS gone FOR EACH STATEMENT EXECUTE FUNCTION orders_removed();

SELECT tgname, tgrelid::regclass, tgtype, tgenabled, tgfoid::regproc
FROM pg_trigger WHERE NOT tgisinternal ORDER BY tgname;

-- Today's orders and two paid ones are handed to carriers; one was shipped already.
INSERT INTO shipments (order_id, carrier, tracking, handed_at)
VALUES (4001, 'ups', '1Z999', '2026-01-05 15:00:00+00'),
       (4002, 'dhl', NULL, '2026-01-05 15:10:00+00'),
       (4004, 'post', 'RR123', '2026-01-05 15:20:00+00'),
       (8, 'ups', '1Z998', '2025-01-02 12:00:00+00'),
       (3, 'ups', '1Z997', '2025-01-03 12:00:00+00')
RETURNING id, order_id, carrier;

SELECT s.id, s.order_id, s.carrier, s.tracking, o.status, o.shipped_at, s.handed_at
FROM shipments s JOIN orders o ON o.id = s.order_id
ORDER BY s.id;

SELECT seq, order_id, old_status, new_status, changed_by FROM order_audit ORDER BY seq;

--@ error 23505
INSERT INTO shipments (order_id, carrier, handed_at) VALUES (4001, 'dhl', '2026-01-05 16:00:00+00');

--@ error 23514
INSERT INTO shipments (order_id, carrier, handed_at) VALUES (15, 'pigeon', '2026-01-05 16:00:00+00');

-- Shipped without a date: the trigger fills it in.
UPDATE orders SET status = 'shipped', shipped_at = NULL WHERE id IN (1, 15) RETURNING id, status, placed_at, shipped_at;

-- Delivered orders do not go back.
--@ error P0001
UPDATE orders SET status = 'paid' WHERE id = 4;

UPDATE orders SET status = 'delivered' WHERE id IN (4001, 4002, 8) RETURNING id, status;

-- Updates that do not change the status leave no audit row.
UPDATE orders SET status = status, note = 'checked' WHERE id IN (4001, 15) RETURNING id, status, note;

SELECT seq, order_id, old_status, new_status FROM order_audit ORDER BY seq;

-- A failed update inside a transaction takes its audit rows with it.
BEGIN;
UPDATE orders SET status = 'cancelled' WHERE id = 4004;
SELECT count(*) FROM order_audit;
--@ error P0001
UPDATE orders SET status = 'new' WHERE id IN (4002, 4004);
ROLLBACK;

SELECT id, status FROM orders WHERE id IN (4002, 4004) ORDER BY id;
SELECT max(seq), count(*) FROM order_audit;

-- New columns: a constant default needs no rewrite, a stored generated one does.
SELECT relname, relfilenode, relnatts FROM pg_class WHERE relname IN ('orders', 'customers') ORDER BY relname;
ALTER TABLE orders ADD COLUMN priority smallint NOT NULL DEFAULT 0;
ALTER TABLE orders ADD COLUMN channel text DEFAULT 'web';
SELECT attname, attnum, atthasdef, atthasmissing, attmissingval
FROM pg_attribute WHERE attrelid = 'orders'::regclass AND attnum > 0 ORDER BY attnum;

UPDATE orders SET priority = 2, channel = 'phone' WHERE customer_id = 42 RETURNING id, priority, channel;

INSERT INTO orders (customer_id, placed_at, channel)
VALUES (77, '2026-01-05 17:00:00+00', 'app'), (78, '2026-01-05 17:05:00+00', DEFAULT)
RETURNING id, customer_id, status, priority, channel;

SELECT channel, priority, count(*), min(id), max(id) FROM orders GROUP BY channel, priority ORDER BY channel, priority;

ALTER TABLE customers ADD COLUMN credit_band text
    GENERATED ALWAYS AS (CASE WHEN credit >= 400 THEN 'high' WHEN credit >= 100 THEN 'mid' ELSE 'low' END) STORED;

SELECT relname, relfilenode, relnatts FROM pg_class WHERE relname IN ('orders', 'customers') ORDER BY relname;

SELECT credit_band, count(*), min(credit), max(credit) FROM customers GROUP BY credit_band ORDER BY credit_band;

--@ error 428C9
UPDATE customers SET credit_band = 'high' WHERE id = 3;

-- Indexes, and the plans that use them.
CREATE INDEX orders_open_idx ON orders (customer_id, placed_at) WHERE status IN ('new', 'paid');
CREATE INDEX products_attrs_idx ON products USING gin (attrs jsonb_path_ops);
CREATE UNIQUE INDEX customers_lower_email_idx ON customers (lower(email));
ANALYZE orders, products, customers;

EXPLAIN SELECT id, placed_at FROM orders WHERE status = 'new' AND customer_id = 42 ORDER BY placed_at;
SELECT id, placed_at FROM orders WHERE status = 'new' AND customer_id = 42 ORDER BY placed_at;

-- The catalogue is small enough to scan; make the planner use the GIN index anyway.
EXPLAIN SELECT id FROM products WHERE attrs @> '{"color": "red", "rating": 4.9}';
SET enable_seqscan = off;
EXPLAIN SELECT id FROM products WHERE attrs @> '{"color": "red", "rating": 4.9}';
SELECT id, sku FROM products WHERE attrs @> '{"color": "red", "rating": 4.9}' ORDER BY id;
SELECT id, sku, attrs ->> 'rating' AS rating FROM products WHERE attrs @> '{"color": "black"}' AND attrs ? 'rating' AND id > 180 ORDER BY id;
RESET enable_seqscan;

--@ error 23505
INSERT INTO customers (email, name, country, signed_up) VALUES ('USER5@example.com', 'Shouty', 'US', '2026-01-05');

SELECT indexrelid::regclass, indisunique, indnatts, pg_get_indexdef(indexrelid)
FROM pg_index WHERE indrelid IN ('orders'::regclass, 'products'::regclass, 'customers'::regclass)
ORDER BY indexrelid::regclass::text;

-- The cart is no longer needed; the enum is still in use.
DROP TABLE carts;
SELECT count(*) FROM pg_class WHERE relname LIKE 'carts%';

--@ error 2BP01
DROP TYPE order_status;

-- The audit log is cleared; the orders cannot be truncated from under their lines.
TRUNCATE order_audit RESTART IDENTITY;
--@ error 0A000
TRUNCATE orders;

UPDATE orders SET status = 'paid' WHERE id = 4004 RETURNING id, status;
SELECT seq, order_id, old_status, new_status FROM order_audit ORDER BY seq;

------------------------------------------------------------------------------
-- Evening: old orders are archived away, and the tables vacuumed.
------------------------------------------------------------------------------

CREATE TABLE orders_archive (LIKE orders INCLUDING DEFAULTS);

WITH moved AS (
    DELETE FROM orders
    WHERE placed_at < '2025-04-01' AND status IN ('delivered', 'cancelled')
    RETURNING *
)
INSERT INTO orders_archive SELECT * FROM moved;

SELECT status, count(*), min(id), max(id), min(placed_at), max(placed_at)
FROM orders_archive GROUP BY status ORDER BY status;

SELECT status, count(*), min(id), max(id) FROM orders GROUP BY status ORDER BY status;

SELECT count(*), sum(quantity * unit_price), min(order_id), max(order_id) FROM order_items;

-- The shipment of order 8 went with it.
SELECT order_id, carrier FROM shipments ORDER BY order_id;

SELECT relname, relpages, reltuples FROM pg_class
WHERE relname IN ('orders', 'order_items', 'orders_customer_idx', 'order_items_pkey')
ORDER BY relname;

VACUUM orders;
VACUUM (ANALYZE) order_items;

SELECT relname, relpages, reltuples, relallvisible > 0 AS some_visible FROM pg_class
WHERE relname IN ('orders', 'order_items', 'orders_customer_idx', 'order_items_pkey')
ORDER BY relname;

-- The next order fills space vacuum freed.
INSERT INTO orders (customer_id, placed_at, note)
VALUES (42, '2026-01-05 21:00:00+00', 'late order')
RETURNING ctid, id, status, priority, channel;

INSERT INTO order_items
SELECT currval('orders_id_seq'), 1, 203, 1, price FROM products WHERE id = 203
RETURNING ctid, order_id, line_no, unit_price;

-- The morning's reads, once more.
SELECT o.id, o.status, o.placed_at, o.shipped_at, o.priority, o.channel, count(oi.line_no) AS lines,
       sum(oi.quantity * oi.unit_price) AS total
FROM orders o LEFT JOIN order_items oi ON oi.order_id = o.id
WHERE o.customer_id = 42
GROUP BY o.id
ORDER BY o.placed_at, o.id;

SELECT p.id, p.name, sum(oi.quantity) AS units, sum(oi.quantity * oi.unit_price) AS revenue
FROM order_items oi
     JOIN orders o ON o.id = oi.order_id
     JOIN products p ON p.id = oi.product_id
WHERE o.placed_at >= '2025-01-01' AND o.placed_at < '2025-04-01' AND o.status <> 'cancelled'
GROUP BY p.id
ORDER BY revenue DESC, p.id
LIMIT 10;

SELECT date_trunc('month', placed_at) AS month, count(*) AS orders,
       count(*) FILTER (WHERE status = 'cancelled') AS cancelled
FROM orders
WHERE placed_at < '2025-07-01'
GROUP BY 1 ORDER BY 1;

--@ binary
SELECT o.id, o.status, o.priority, o.channel, o.placed_at, c.credit_band, c.tags,
       s.carrier, s.handed_at
FROM orders o JOIN customers c ON c.id = o.customer_id LEFT JOIN shipments s ON s.order_id = o.id
WHERE o.id > 4000
ORDER BY o.id;

-- A last consistency check over everything the day touched.
SELECT (SELECT count(*) FROM orders) AS orders,
       (SELECT count(*) FROM orders_archive) AS archived,
       (SELECT count(*) FROM order_items) AS items,
       (SELECT count(*) FROM order_items oi WHERE NOT EXISTS (SELECT FROM orders o WHERE o.id = oi.order_id)) AS orphans,
       (SELECT count(*) FROM inventory) AS stocked,
       (SELECT sum(on_hand) FROM inventory) AS on_hand,
       (SELECT count(*) FROM customers) AS customers,
       (SELECT sum(credit) FROM customers) AS credit,
       (SELECT count(*) FROM order_audit) AS audited;
