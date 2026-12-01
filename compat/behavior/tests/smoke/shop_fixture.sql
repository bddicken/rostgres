-- The shop fixture loads, and holds what its header promises.
--@ include fixtures/shop.sql

SELECT (SELECT count(*) FROM customers) AS customers,
       (SELECT count(*) FROM categories) AS categories,
       (SELECT count(*) FROM products) AS products,
       (SELECT count(*) FROM inventory) AS inventory,
       (SELECT count(*) FROM orders) AS orders,
       (SELECT count(*) FROM order_items) AS order_items;

SELECT status, count(*), min(placed_at), max(shipped_at) FROM orders GROUP BY status ORDER BY status;

SELECT sum(quantity * unit_price) AS revenue, avg(quantity) FROM order_items;

SELECT id, email, country, signed_up, credit, tags, profile FROM customers WHERE id <= 5 ORDER BY id;
