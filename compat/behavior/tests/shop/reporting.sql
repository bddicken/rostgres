-- Reporting on the shop: the queries an analyst runs against the order
-- history.  First on the bare schema, with EXPLAIN on the heavier ones; then
-- the physical design changes under them (indexes of several kinds, a
-- materialized view, extended statistics, ANALYZE) and the same queries and
-- plans are asked for again; then a few planner settings are turned off and
-- the plans are asked for once more.  The answers must not move, the plans
-- must move the same way on both servers.
--@ include fixtures/shop.sql

-- ---------------------------------------------------------------------------
-- The data set at a glance.

SELECT count(*), min(placed_at), max(placed_at), count(shipped_at), count(note)
FROM orders;

SELECT status, count(*), count(shipped_at), min(id), max(id)
FROM orders GROUP BY status ORDER BY status;

SELECT count(*), sum(quantity), sum(quantity * unit_price), min(unit_price), max(unit_price)
FROM order_items;

-- ---------------------------------------------------------------------------
-- Joins.

-- Revenue per country: three tables, inner joins.
SELECT c.country, count(DISTINCT o.id) AS orders, count(*) AS lines,
       sum(oi.quantity * oi.unit_price) AS revenue
FROM customers c
JOIN orders o ON o.customer_id = c.id
JOIN order_items oi ON oi.order_id = o.id
WHERE o.status <> 'cancelled'
GROUP BY c.country
ORDER BY revenue DESC, c.country;

EXPLAIN
SELECT c.country, count(DISTINCT o.id) AS orders, count(*) AS lines,
       sum(oi.quantity * oi.unit_price) AS revenue
FROM customers c
JOIN orders o ON o.customer_id = c.id
JOIN order_items oi ON oi.order_id = o.id
WHERE o.status <> 'cancelled'
GROUP BY c.country
ORDER BY revenue DESC, c.country;

-- Four tables: revenue per top-level category and quarter.
SELECT parent.name AS area, extract(quarter FROM o.placed_at) AS q,
       sum(oi.quantity) AS units, sum(oi.quantity * oi.unit_price) AS revenue
FROM order_items oi
JOIN orders o ON o.id = oi.order_id
JOIN products p ON p.id = oi.product_id
JOIN categories leaf ON leaf.id = p.category_id
JOIN categories parent ON parent.id = leaf.parent_id
WHERE o.status IN ('shipped', 'delivered')
GROUP BY parent.name, q
ORDER BY parent.name, q;

-- Left join: Audio products and what they sold in December, zero included.
SELECT p.id, p.sku, p.discontinued, coalesce(s.qty, 0) AS dec_qty
FROM products p
LEFT JOIN (SELECT oi.product_id, sum(oi.quantity) AS qty
           FROM order_items oi JOIN orders o ON o.id = oi.order_id
           WHERE o.placed_at >= '2025-12-01' AND o.status <> 'cancelled'
           GROUP BY oi.product_id) s ON s.product_id = p.id
WHERE p.category_id = 7
ORDER BY dec_qty, p.id;

-- Full join: categories against the product counts, with a stray category
-- on the right that has no row on the left.
SELECT coalesce(c.id, x.category_id) AS id, c.name, x.n
FROM categories c
FULL JOIN (SELECT category_id, count(*) AS n FROM products GROUP BY category_id
           UNION ALL SELECT 99, 0) x ON x.category_id = c.id
ORDER BY 1;

-- Lateral: the two best-selling products of every category.
SELECT c.name, t.product_id, t.revenue
FROM categories c
CROSS JOIN LATERAL (
    SELECT oi.product_id, sum(oi.quantity * oi.unit_price) AS revenue
    FROM order_items oi JOIN products p ON p.id = oi.product_id
    WHERE p.category_id = c.id
    GROUP BY oi.product_id
    ORDER BY revenue DESC, oi.product_id
    LIMIT 2) t
ORDER BY c.name, t.revenue DESC, t.product_id;

EXPLAIN
SELECT c.name, t.product_id, t.revenue
FROM categories c
CROSS JOIN LATERAL (
    SELECT oi.product_id, sum(oi.quantity * oi.unit_price) AS revenue
    FROM order_items oi JOIN products p ON p.id = oi.product_id
    WHERE p.category_id = c.id
    GROUP BY oi.product_id
    ORDER BY revenue DESC, oi.product_id
    LIMIT 2) t
ORDER BY c.name, t.revenue DESC, t.product_id;

-- Left lateral: the last order of the first ten customers, and of one that
-- does not exist.
SELECT c.id, last.id AS last_order, last.placed_at, last.status
FROM (SELECT id FROM customers WHERE id <= 10 UNION ALL SELECT 9999) c
LEFT JOIN LATERAL (SELECT o.id, o.placed_at, o.status FROM orders o
                   WHERE o.customer_id = c.id
                   ORDER BY o.placed_at DESC LIMIT 1) last ON true
ORDER BY c.id;

-- Semi join: VIP customers with at least one cancelled order.
SELECT c.id, c.name, c.tags
FROM customers c
WHERE 'vip' = ANY (c.tags)
  AND EXISTS (SELECT 1 FROM orders o WHERE o.customer_id = c.id AND o.status = 'cancelled')
ORDER BY c.id
LIMIT 15;

-- Anti join: products with no delivered sale among the December orders.
SELECT p.id, p.name, p.category_id
FROM products p
WHERE NOT EXISTS (SELECT 1 FROM order_items oi JOIN orders o ON o.id = oi.order_id
                  WHERE oi.product_id = p.id AND o.placed_at >= '2025-12-01'
                    AND o.status = 'delivered')
ORDER BY p.id;

EXPLAIN
SELECT p.id, p.name, p.category_id
FROM products p
WHERE NOT EXISTS (SELECT 1 FROM order_items oi JOIN orders o ON o.id = oi.order_id
                  WHERE oi.product_id = p.id AND o.placed_at >= '2025-12-01'
                    AND o.status = 'delivered')
ORDER BY p.id;

-- NOT IN: customers with no delivered order in March.
SELECT count(*), min(id), max(id)
FROM customers
WHERE id NOT IN (SELECT customer_id FROM orders
                 WHERE status = 'delivered'
                   AND placed_at >= '2025-03-01' AND placed_at < '2025-04-01');

-- NOT IN against a list with a NULL in it is never true.
SELECT count(*) FROM products
WHERE weight_kg NOT IN (SELECT weight_kg FROM products WHERE id BETWEEN 9 AND 12);

SELECT count(*) FROM products
WHERE weight_kg NOT IN (SELECT weight_kg FROM products WHERE id BETWEEN 9 AND 10);

-- ---------------------------------------------------------------------------
-- Aggregates.

SELECT date_trunc('quarter', placed_at) AS q,
       count(*) AS orders,
       count(*) FILTER (WHERE status = 'cancelled') AS cancelled,
       count(*) FILTER (WHERE status IN ('shipped', 'delivered')) AS sent,
       round(avg(extract(epoch FROM shipped_at - placed_at) / 86400)
             FILTER (WHERE shipped_at IS NOT NULL), 4) AS avg_days_to_ship,
       max(shipped_at - placed_at) FILTER (WHERE status = 'shipped') AS slowest
FROM orders
GROUP BY 1
ORDER BY 1;

SELECT p.category_id,
       count(DISTINCT oi.order_id) AS orders,
       count(DISTINCT p.id) AS products,
       string_agg(DISTINCT p.attrs->>'color', '/' ORDER BY p.attrs->>'color') AS colors,
       (array_agg(p.id ORDER BY p.price DESC, p.id))[1:3] AS priciest,
       sum(oi.quantity) FILTER (WHERE p.discontinued) AS discontinued_units
FROM products p JOIN order_items oi ON oi.product_id = p.id
GROUP BY p.category_id
ORDER BY p.category_id;

SELECT o.customer_id,
       string_agg(o.id::text, ',' ORDER BY o.placed_at) AS order_ids,
       array_agg(DISTINCT o.status ORDER BY o.status) AS statuses,
       jsonb_agg(jsonb_build_object('id', o.id, 's', o.status) ORDER BY o.id DESC) AS recent,
       bool_and(o.shipped_at IS NOT NULL) AS all_shipped,
       bool_or(o.note IS NOT NULL) AS any_note
FROM orders o
WHERE o.customer_id IN (1, 2, 3, 250, 500)
GROUP BY o.customer_id
ORDER BY o.customer_id;

-- ROLLUP, CUBE, GROUPING SETS.
SELECT c.country, o.status, count(*) AS orders, grouping(c.country, o.status) AS g
FROM orders o JOIN customers c ON c.id = o.customer_id
WHERE c.country IN ('US', 'JP', 'BR')
GROUP BY ROLLUP (c.country, o.status)
ORDER BY c.country NULLS LAST, o.status NULLS LAST;

SELECT o.status, extract(quarter FROM o.placed_at) AS q, count(*), sum(oi.quantity)
FROM orders o JOIN order_items oi ON oi.order_id = o.id
GROUP BY CUBE (o.status, q)
ORDER BY o.status NULLS LAST, q NULLS LAST;

SELECT p.category_id, p.discontinued, p.attrs->>'color' AS color,
       count(*), round(avg(p.price), 2) AS avg_price,
       grouping(p.category_id, p.discontinued, p.attrs->>'color') AS g
FROM products p
GROUP BY GROUPING SETS ((p.category_id, p.discontinued), (p.attrs->>'color'), ())
ORDER BY g, p.category_id NULLS LAST, p.discontinued NULLS LAST, color NULLS LAST;

EXPLAIN
SELECT o.status, extract(quarter FROM o.placed_at) AS q, count(*), sum(oi.quantity)
FROM orders o JOIN order_items oi ON oi.order_id = o.id
GROUP BY CUBE (o.status, q)
ORDER BY o.status NULLS LAST, q NULLS LAST;

-- HAVING: customers who spent more than 9000 outside cancelled orders.
SELECT o.customer_id, count(DISTINCT o.id) AS orders, sum(oi.quantity * oi.unit_price) AS spent
FROM orders o JOIN order_items oi ON oi.order_id = o.id
WHERE o.status <> 'cancelled'
GROUP BY o.customer_id
HAVING sum(oi.quantity * oi.unit_price) > 9000
ORDER BY spent DESC, o.customer_id;

-- Percentiles and statistics.
SELECT category_id,
       percentile_cont(0.5) WITHIN GROUP (ORDER BY price) AS median,
       percentile_disc(ARRAY[0.1, 0.5, 0.9]) WITHIN GROUP (ORDER BY price) AS deciles,
       mode() WITHIN GROUP (ORDER BY attrs->>'color') AS common_color,
       round(stddev_samp(price), 4) AS sd, round(var_pop(price), 4) AS var
FROM products
GROUP BY category_id
ORDER BY category_id;

SELECT round(corr(price, weight_kg)::numeric, 10) AS corr,
       round(regr_slope(price, weight_kg)::numeric, 10) AS slope,
       round(regr_intercept(price, weight_kg)::numeric, 8) AS intercept,
       regr_count(price, weight_kg) AS n,
       round(covar_pop(price, weight_kg)::numeric, 6) AS covar
FROM products;

SELECT rank(500) WITHIN GROUP (ORDER BY price) AS r,
       dense_rank(500) WITHIN GROUP (ORDER BY price) AS dr,
       round(percent_rank(500) WITHIN GROUP (ORDER BY price)::numeric, 6) AS pr,
       round(cume_dist(500) WITHIN GROUP (ORDER BY price)::numeric, 6) AS cd
FROM products;

--@ bind 0.25 7
SELECT percentile_cont($1::float8) WITHIN GROUP (ORDER BY quantity * unit_price) AS p,
       count(*)
FROM order_items oi JOIN products p ON p.id = oi.product_id
WHERE p.category_id = $2;

-- ---------------------------------------------------------------------------
-- Window functions.

-- Monthly revenue with a running total, a three-month moving average and
-- the change against the month before.
SELECT month, revenue,
       sum(revenue) OVER (ORDER BY month ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS running,
       round(avg(revenue) OVER (ORDER BY month ROWS BETWEEN 2 PRECEDING AND CURRENT ROW), 2) AS ma3,
       revenue - lag(revenue) OVER (ORDER BY month) AS delta,
       lead(month) OVER (ORDER BY month) AS next_month
FROM (SELECT date_trunc('month', o.placed_at) AS month, sum(oi.quantity * oi.unit_price) AS revenue
      FROM orders o JOIN order_items oi ON oi.order_id = o.id
      WHERE o.status <> 'cancelled'
      GROUP BY 1) m
ORDER BY month;

EXPLAIN
SELECT month, revenue,
       sum(revenue) OVER (ORDER BY month ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS running,
       round(avg(revenue) OVER (ORDER BY month ROWS BETWEEN 2 PRECEDING AND CURRENT ROW), 2) AS ma3,
       revenue - lag(revenue) OVER (ORDER BY month) AS delta,
       lead(month) OVER (ORDER BY month) AS next_month
FROM (SELECT date_trunc('month', o.placed_at) AS month, sum(oi.quantity * oi.unit_price) AS revenue
      FROM orders o JOIN order_items oi ON oi.order_id = o.id
      WHERE o.status <> 'cancelled'
      GROUP BY 1) m
ORDER BY month;

-- RANGE with an interval offset: how many orders each customer placed in
-- the thirty days up to each order.
SELECT customer_id, id, placed_at,
       count(*) OVER w30 AS last_30d,
       min(placed_at) OVER w30 AS window_start,
       first_value(id) OVER (PARTITION BY customer_id ORDER BY placed_at) AS first_order
FROM orders
WHERE customer_id IN (7, 8, 9)
WINDOW w30 AS (PARTITION BY customer_id ORDER BY placed_at
               RANGE BETWEEN interval '30 days' PRECEDING AND CURRENT ROW)
ORDER BY customer_id, placed_at;

-- RANGE over numeric peers and GROUPS over category peers, with each kind
-- of EXCLUDE.
SELECT id, category_id, price,
       count(*) OVER (ORDER BY price RANGE BETWEEN 50 PRECEDING AND 50 FOLLOWING) AS near_price,
       sum(price) OVER (ORDER BY category_id GROUPS BETWEEN 1 PRECEDING AND 1 FOLLOWING) AS nbr_groups,
       count(*) OVER (ORDER BY category_id GROUPS BETWEEN CURRENT ROW AND CURRENT ROW EXCLUDE CURRENT ROW) AS same_cat_others,
       count(*) OVER (ORDER BY category_id GROUPS BETWEEN 1 PRECEDING AND CURRENT ROW EXCLUDE GROUP) AS prev_cat,
       sum(id) OVER (ORDER BY category_id RANGE BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING EXCLUDE TIES) AS rest_and_me,
       count(*) OVER (ORDER BY category_id ROWS BETWEEN 2 PRECEDING AND 2 FOLLOWING EXCLUDE NO OTHERS) AS five
FROM products
WHERE id <= 40
ORDER BY id;

-- Ranking.
SELECT p.id, p.category_id, s.units,
       row_number() OVER w AS rn, rank() OVER w AS rk, dense_rank() OVER w AS drk,
       round(percent_rank() OVER w::numeric, 4) AS pr, round(cume_dist() OVER w::numeric, 4) AS cd,
       ntile(3) OVER w AS tercile,
       nth_value(p.id, 2) OVER (w ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING) AS runner_up,
       last_value(p.id) OVER (w ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING) AS worst
FROM products p
JOIN (SELECT product_id, sum(quantity) AS units FROM order_items GROUP BY product_id) s
  ON s.product_id = p.id
WHERE p.category_id IN (5, 12)
WINDOW w AS (PARTITION BY p.category_id ORDER BY s.units DESC, p.id)
ORDER BY p.category_id, rn;

-- Each customer's share of their country's revenue, top three per country.
SELECT country, customer_id, spent, share, place
FROM (SELECT c.country, c.id AS customer_id, sum(oi.quantity * oi.unit_price) AS spent,
             round(100 * sum(oi.quantity * oi.unit_price)
                   / sum(sum(oi.quantity * oi.unit_price)) OVER (PARTITION BY c.country), 3) AS share,
             rank() OVER (PARTITION BY c.country ORDER BY sum(oi.quantity * oi.unit_price) DESC) AS place
      FROM customers c JOIN orders o ON o.customer_id = c.id JOIN order_items oi ON oi.order_id = o.id
      GROUP BY c.country, c.id) t
WHERE place <= 3
ORDER BY country, place, customer_id;

-- ---------------------------------------------------------------------------
-- CTEs.

WITH RECURSIVE tree AS (
    SELECT id, parent_id, name, 0 AS depth, name AS path, ARRAY[id] AS ids
    FROM categories WHERE parent_id IS NULL
    UNION ALL
    SELECT c.id, c.parent_id, c.name, t.depth + 1, t.path || ' > ' || c.name, t.ids || c.id
    FROM categories c JOIN tree t ON c.parent_id = t.id)
SELECT id, depth, path, ids FROM tree ORDER BY path;

EXPLAIN
WITH RECURSIVE tree AS (
    SELECT id, parent_id, name, 0 AS depth, name AS path, ARRAY[id] AS ids
    FROM categories WHERE parent_id IS NULL
    UNION ALL
    SELECT c.id, c.parent_id, c.name, t.depth + 1, t.path || ' > ' || c.name, t.ids || c.id
    FROM categories c JOIN tree t ON c.parent_id = t.id)
SELECT id, depth, path, ids FROM tree ORDER BY path;

-- Revenue rolled up the tree: every category with everything beneath it.
WITH RECURSIVE anc AS (
    SELECT id AS cat, id AS ancestor FROM categories
    UNION ALL
    SELECT a.cat, c.parent_id FROM anc a JOIN categories c ON c.id = a.ancestor
    WHERE c.parent_id IS NOT NULL)
SELECT a.ancestor, cat.name, count(DISTINCT p.id) AS products,
       sum(oi.quantity * oi.unit_price) AS revenue
FROM anc a
JOIN categories cat ON cat.id = a.ancestor
JOIN products p ON p.category_id = a.cat
JOIN order_items oi ON oi.product_id = p.id
GROUP BY a.ancestor, cat.name
ORDER BY a.ancestor;

-- SEARCH and CYCLE clauses.
WITH RECURSIVE t(id, name) AS (
    SELECT id, name FROM categories WHERE parent_id IS NULL
    UNION ALL
    SELECT c.id, c.name FROM categories c JOIN t ON c.parent_id = t.id)
    SEARCH DEPTH FIRST BY id SET ord
SELECT id, name, ord FROM t ORDER BY ord;

WITH RECURSIVE t(id, name, lvl) AS (
    SELECT id, name, 0 FROM categories WHERE parent_id IS NULL
    UNION ALL
    SELECT c.id, c.name, t.lvl + 1 FROM categories c JOIN t ON c.parent_id = t.id)
    SEARCH BREADTH FIRST BY id SET ord
SELECT id, name, lvl FROM t ORDER BY ord;

WITH RECURSIVE walk(id, step) AS (
    SELECT 1, 0
    UNION ALL
    SELECT (w.id * 7) % 20 + 1, w.step + 1 FROM walk w)
    CYCLE id SET is_cycle USING path
SELECT id, step, is_cycle, path FROM walk ORDER BY step;

-- A plain CTE used twice, and a MATERIALIZED one.
WITH monthly AS MATERIALIZED (
    SELECT date_trunc('month', placed_at) AS m, count(*) AS n FROM orders GROUP BY 1)
SELECT a.m, a.n, b.n AS prev_n, a.n - b.n AS diff
FROM monthly a LEFT JOIN monthly b ON b.m = a.m - interval '1 month'
ORDER BY a.m;

-- ---------------------------------------------------------------------------
-- Set operations.

SELECT customer_id FROM orders WHERE status = 'cancelled' AND placed_at < '2025-02-01'
INTERSECT
SELECT id FROM customers WHERE country IN ('US', 'DE', 'FR')
ORDER BY 1;

SELECT customer_id FROM orders WHERE placed_at < '2025-01-15'
EXCEPT
SELECT customer_id FROM orders WHERE status = 'delivered' AND placed_at < '2025-04-01'
ORDER BY 1;

SELECT 'country' AS kind, country::text AS key, count(*) AS n FROM customers GROUP BY country
UNION ALL
SELECT 'tag', unnest(tags), count(*) FROM customers GROUP BY unnest(tags)
UNION
SELECT 'color', attrs->>'color', count(*) FROM products GROUP BY attrs->>'color'
ORDER BY kind, key;

SELECT count(*) FROM (
    SELECT product_id FROM order_items WHERE quantity = 5
    EXCEPT ALL
    SELECT product_id FROM order_items WHERE quantity = 1) x;

-- ---------------------------------------------------------------------------
-- Subqueries.

-- Correlated: each order's value against the customer's average order.
SELECT o.id, o.customer_id,
       (SELECT sum(quantity * unit_price) FROM order_items WHERE order_id = o.id) AS value,
       (SELECT round(avg(t.v), 2) FROM (SELECT sum(oi.quantity * oi.unit_price) AS v
                                        FROM orders o2 JOIN order_items oi ON oi.order_id = o2.id
                                        WHERE o2.customer_id = o.customer_id
                                        GROUP BY o2.id) t) AS cust_avg
FROM orders o
WHERE o.customer_id = 42
ORDER BY o.id;

-- Scalar subqueries in the select list and in WHERE.
SELECT (SELECT max(placed_at) FROM orders) AS latest,
       (SELECT name FROM products ORDER BY price DESC, id LIMIT 1) AS priciest,
       (SELECT count(*) FROM customers WHERE profile IS NULL) AS no_profile;

SELECT id, sku, price
FROM products
WHERE price > (SELECT avg(price) * 1.8 FROM products)
ORDER BY price DESC, id;

SELECT p.id, p.price, p.category_id
FROM products p
WHERE p.price = (SELECT max(p2.price) FROM products p2 WHERE p2.category_id = p.category_id)
ORDER BY p.category_id, p.id;

-- ANY and ALL.
SELECT id, price FROM products
WHERE price > ALL (SELECT price FROM products WHERE category_id = 5)
ORDER BY id;

SELECT count(*) FROM orders
WHERE customer_id = ANY (SELECT id FROM customers WHERE 'wholesale' = ANY (tags));

-- ---------------------------------------------------------------------------
-- DISTINCT ON, LIMIT, OFFSET, FETCH.

SELECT DISTINCT ON (customer_id) customer_id, id, placed_at, status
FROM orders
WHERE customer_id <= 15
ORDER BY customer_id, placed_at DESC;

EXPLAIN
SELECT DISTINCT ON (customer_id) customer_id, id, placed_at, status
FROM orders
WHERE customer_id <= 15
ORDER BY customer_id, placed_at DESC;

SELECT id, placed_at FROM orders ORDER BY placed_at DESC, id LIMIT 5 OFFSET 10;

SELECT id, price FROM products ORDER BY price DESC, id OFFSET 3 ROWS FETCH NEXT 4 ROWS ONLY;

-- WITH TIES: everyone tied with the fifth; sorted completely outside.
SELECT * FROM (
    SELECT customer_id, count(*) AS n FROM orders
    WHERE status = 'delivered'
    GROUP BY customer_id
    ORDER BY count(*) DESC
    FETCH FIRST 5 ROWS WITH TIES) t
ORDER BY n DESC, customer_id;

SELECT * FROM (
    SELECT id, category_id FROM products ORDER BY category_id FETCH FIRST 1 ROW WITH TIES) t
ORDER BY id;

-- ---------------------------------------------------------------------------
-- Time.

SELECT date_trunc('week', placed_at) AS week, count(*), min(id), max(id)
FROM orders
WHERE placed_at < '2025-03-01'
GROUP BY 1 ORDER BY 1;

SELECT date_bin('6 hours', placed_at, timestamptz '2025-01-01') AS bucket, count(*)
FROM orders
WHERE placed_at >= '2025-05-01' AND placed_at < '2025-05-03'
GROUP BY 1 ORDER BY 1;

SELECT extract(isodow FROM placed_at) AS dow, to_char(placed_at, 'Dy') AS day,
       count(*), round(avg(extract(hour FROM placed_at)), 3) AS avg_hour
FROM orders GROUP BY 1, 2 ORDER BY 1;

-- A calendar from generate_series, with months that had no orders.
SELECT cal.m, to_char(cal.m, 'YYYY-MM') AS label, count(o.id) AS orders,
       coalesce(sum(o.id), 0) AS id_sum
FROM generate_series(timestamptz '2024-11-01', timestamptz '2026-02-01', interval '1 month') AS cal(m)
LEFT JOIN orders o ON o.placed_at >= cal.m AND o.placed_at < cal.m + interval '1 month'
GROUP BY cal.m
ORDER BY cal.m;

SELECT c.signed_up::date AS day, age(timestamptz '2026-01-01', c.signed_up) AS tenure,
       justify_hours(timestamptz '2026-01-01' - c.signed_up) AS raw
FROM customers c WHERE c.id IN (1, 100, 500) ORDER BY c.id;

-- Customers' first and repeat purchases, a cohort table by signup quarter.
SELECT date_trunc('quarter', c.signed_up) AS cohort,
       count(DISTINCT c.id) AS customers,
       count(DISTINCT o.customer_id) FILTER (WHERE o.placed_at < c.signed_up + interval '90 days') AS bought_90d,
       min(o.placed_at - c.signed_up) AS fastest
FROM customers c JOIN orders o ON o.customer_id = c.id
WHERE o.placed_at >= c.signed_up
GROUP BY 1 ORDER BY 1;

-- ---------------------------------------------------------------------------
-- jsonb and arrays.

SELECT profile->>'newsletter' AS nl, count(*), min((profile->>'age')::int), max((profile->>'age')::int),
       round(avg((profile->>'age')::int), 3) AS avg_age
FROM customers
GROUP BY 1 ORDER BY 1 NULLS LAST;

SELECT lang, count(*) FROM customers, jsonb_array_elements_text(profile->'langs') AS lang
GROUP BY lang ORDER BY lang;

SELECT id, profile, profile @> '{"newsletter": true}' AS subscribed, profile ? 'langs' AS has_langs,
       profile->'langs'->>1 AS second_lang, profile #> '{langs,0}' AS first_lang,
       jsonb_path_query_array(profile, '$.langs[*] ? (@ != "en")') AS other_langs
FROM customers WHERE id <= 6 ORDER BY id;

SELECT jsonb_object_agg(attrs->>'color', n ORDER BY attrs->>'color') AS by_color
FROM (SELECT attrs, count(*) OVER (PARTITION BY attrs->>'color') AS n FROM products WHERE id <= 8) x;

SELECT id, jsonb_set(attrs, '{rating}', to_jsonb(round((attrs->>'rating')::numeric + 1, 1))) AS bumped,
       attrs - 'color' AS no_color, attrs || '{"sale": true}' AS on_sale,
       jsonb_typeof(attrs->'rating') AS t
FROM products WHERE id IN (1, 49, 50) ORDER BY id;

SELECT key, jsonb_typeof(value) AS t, count(*)
FROM customers, jsonb_each(profile)
GROUP BY key, jsonb_typeof(value) ORDER BY key, t;

SELECT jsonb_pretty(jsonb_build_object('top', jsonb_agg(x ORDER BY x->>'sku')))
FROM (SELECT jsonb_build_object('sku', sku, 'price', price, 'attrs', attrs) AS x
      FROM products WHERE id <= 3) s;

SELECT count(*) FILTER (WHERE tags && ARRAY['vip', 'net30']) AS vip_or_net30,
       count(*) FILTER (WHERE tags @> ARRAY['wholesale', 'net30']) AS wholesale_net30,
       count(*) FILTER (WHERE cardinality(tags) = 0) AS untagged,
       count(*) FILTER (WHERE 'vip' = ANY (tags)) AS vip
FROM customers;

SELECT id, tags, array_length(tags, 1) AS len, array_position(tags, 'net30') AS pos,
       array_to_string(array_append(tags, 'seen'), '|') AS joined,
       array_remove(tags, 'wholesale') AS removed, tags || ARRAY['x'] AS extended
FROM customers WHERE id IN (5, 7, 14, 35, 36) ORDER BY id;

SELECT tag, ord, count(*) FROM customers, unnest(tags) WITH ORDINALITY AS u(tag, ord)
GROUP BY tag, ord ORDER BY tag, ord;

-- ---------------------------------------------------------------------------
-- Strings and regular expressions.

SELECT id, email,
       regexp_replace(email, '^user(\d+)@(.*)$', '\2 #\1') AS swapped,
       (regexp_match(email, '(\d+)'))[1]::int AS n,
       split_part(email, '@', 2) AS domain,
       upper(left(name, 3)) || lpad(id::text, 4, '0') AS code,
       initcap(replace(name, 'Customer', 'client')) AS nice,
       format('%s <%s>', name, email) AS addr,
       length(name), position('@' IN email)
FROM customers WHERE id IN (1, 22, 333) ORDER BY id;

SELECT count(*) FILTER (WHERE email ~ '^user[0-9]{2}@') AS two_digit,
       count(*) FILTER (WHERE email ~* 'USER1') AS starts_1,
       count(*) FILTER (WHERE name SIMILAR TO 'Customer (1|2)%') AS similar,
       count(*) FILTER (WHERE name LIKE '%7') AS ends_7,
       sum(regexp_count(email, '\d')) AS digits
FROM customers;

SELECT note IS NULL AS no_note, left(note, 20) AS head, length(note), count(*),
       md5(string_agg(note, '' ORDER BY id)) AS h
FROM orders
GROUP BY 1, 2, 3 ORDER BY 1, 2;

SELECT sku, translate(sku, 'SKU-', 'sku_') AS t, substring(sku FROM '\d+$')::int AS num,
       reverse(sku), regexp_split_to_array(sku, '-') AS parts
FROM products WHERE id IN (1, 99, 200) ORDER BY id;

SELECT string_agg(DISTINCT substr(name, 1, 9), ', ' ORDER BY substr(name, 1, 9)) FROM customers;

-- ---------------------------------------------------------------------------
-- Intended errors.

--@ error 22012
SELECT p.category_id, sum(oi.quantity) / (count(*) - count(*)) FROM order_items oi
JOIN products p ON p.id = oi.product_id GROUP BY p.category_id ORDER BY 1;

--@ error 22P02
SELECT (attrs->>'color')::numeric FROM products WHERE id = 1;

--@ error 42702
SELECT id, name FROM orders JOIN customers ON customers.id = orders.customer_id WHERE customer_id = 1;

--@ error 42803
SELECT customer_id, status, count(*) FROM orders GROUP BY customer_id ORDER BY customer_id;

--@ error 42P10
SELECT string_agg(DISTINCT country, ',' ORDER BY id) FROM customers;

--@ error 21000
SELECT (SELECT id FROM orders WHERE customer_id = 1) AS one_order;

--@ error 42P20
SELECT id FROM orders WHERE row_number() OVER (ORDER BY id) < 3;

--@ error 0A000
SELECT date_bin('1 month', timestamptz '2025-05-05', timestamptz '2025-01-01');

-- The session is still fine after them.
SELECT count(*) FROM orders WHERE status = 'paid';

-- ---------------------------------------------------------------------------
-- More plans on the bare schema: these are the ones the physical design
-- below is meant to change.

EXPLAIN SELECT id, customer_id, placed_at FROM orders
WHERE status = 'new' AND placed_at >= '2025-06-01' AND placed_at < '2025-06-15'
ORDER BY placed_at;

EXPLAIN SELECT id, name FROM customers WHERE lower(name) = 'customer 42';

EXPLAIN SELECT id FROM customers WHERE tags @> ARRAY['vip'] ORDER BY id;

EXPLAIN SELECT id FROM products WHERE attrs @> '{"color": "red"}' ORDER BY id;

EXPLAIN SELECT product_id, sum(quantity), sum(quantity * unit_price) FROM order_items
WHERE product_id BETWEEN 10 AND 20 GROUP BY product_id ORDER BY product_id;

EXPLAIN SELECT count(*) FROM products WHERE category_id = 7 AND NOT discontinued;

EXPLAIN SELECT count(*) FROM orders WHERE status = 'shipped' AND shipped_at IS NOT NULL;

EXPLAIN SELECT date_trunc('month', o.placed_at) AS m, sum(oi.quantity * oi.unit_price)
FROM orders o JOIN order_items oi ON oi.order_id = o.id
WHERE o.status <> 'cancelled' GROUP BY 1 ORDER BY 1;

SELECT id, customer_id, placed_at FROM orders
WHERE status = 'new' AND placed_at >= '2025-06-01' AND placed_at < '2025-06-15'
ORDER BY placed_at;

SELECT id, name FROM customers WHERE lower(name) = 'customer 42';

-- ---------------------------------------------------------------------------
-- Change the physical design.

CREATE INDEX orders_status_placed_idx ON orders (status, placed_at);
CREATE INDEX orders_open_idx ON orders (placed_at) WHERE status IN ('new', 'paid');
CREATE INDEX customers_lower_name_idx ON customers (lower(name));
CREATE INDEX customers_tags_idx ON customers USING gin (tags);
CREATE INDEX products_attrs_idx ON products USING gin (attrs jsonb_path_ops);
CREATE INDEX products_color_idx ON products ((attrs->>'color'));
CREATE INDEX order_items_prod_qty_idx ON order_items (product_id, quantity) INCLUDE (unit_price);
CREATE STATISTICS products_cat_disc (ndistinct, dependencies, mcv) ON category_id, discontinued FROM products;
CREATE STATISTICS orders_status_shipped (dependencies, mcv) ON status, (shipped_at IS NULL) FROM orders;

CREATE MATERIALIZED VIEW monthly_sales AS
SELECT date_trunc('month', o.placed_at) AS month, c.country,
       count(DISTINCT o.id) AS orders, sum(oi.quantity) AS units,
       sum(oi.quantity * oi.unit_price) AS revenue
FROM orders o
JOIN customers c ON c.id = o.customer_id
JOIN order_items oi ON oi.order_id = o.id
WHERE o.status <> 'cancelled'
GROUP BY 1, 2;

CREATE UNIQUE INDEX monthly_sales_key ON monthly_sales (month, country);

ANALYZE;

SELECT indexrelid::regclass::text AS idx, indrelid::regclass::text AS tbl, indnatts, indnkeyatts,
       indisunique, pg_get_indexdef(indexrelid) AS def
FROM pg_index
WHERE indrelid IN ('orders'::regclass, 'customers'::regclass, 'products'::regclass,
                   'order_items'::regclass, 'monthly_sales'::regclass)
ORDER BY idx;

SELECT stxname, stxkeys, stxkind, pg_get_statisticsobjdef_columns(oid) AS cols
FROM pg_statistic_ext ORDER BY stxname;

SELECT statistics_name, attnames, exprs, n_distinct, dependencies
FROM pg_stats_ext ORDER BY statistics_name;

SELECT relname, relkind, relpages, reltuples, relhasindex
FROM pg_class
WHERE relname IN ('orders', 'customers', 'products', 'order_items', 'monthly_sales',
                  'orders_status_placed_idx', 'orders_open_idx', 'customers_tags_idx',
                  'products_attrs_idx', 'order_items_prod_qty_idx', 'monthly_sales_key')
ORDER BY relname;

-- The matview agrees with the base tables.
SELECT month, sum(orders) AS orders, sum(units) AS units, sum(revenue) AS revenue
FROM monthly_sales GROUP BY month ORDER BY month;

SELECT country, sum(revenue) FROM monthly_sales GROUP BY country ORDER BY country;

EXPLAIN SELECT * FROM monthly_sales WHERE month = '2025-06-01' ORDER BY country;

-- ---------------------------------------------------------------------------
-- The same plans and answers again.

EXPLAIN SELECT id, customer_id, placed_at FROM orders
WHERE status = 'new' AND placed_at >= '2025-06-01' AND placed_at < '2025-06-15'
ORDER BY placed_at;

EXPLAIN SELECT id, name FROM customers WHERE lower(name) = 'customer 42';

EXPLAIN SELECT id FROM customers WHERE tags @> ARRAY['vip'] ORDER BY id;

EXPLAIN SELECT id FROM products WHERE attrs @> '{"color": "red"}' ORDER BY id;

EXPLAIN SELECT product_id, sum(quantity), sum(quantity * unit_price) FROM order_items
WHERE product_id BETWEEN 10 AND 20 GROUP BY product_id ORDER BY product_id;

EXPLAIN SELECT count(*) FROM products WHERE category_id = 7 AND NOT discontinued;

EXPLAIN SELECT count(*) FROM orders WHERE status = 'shipped' AND shipped_at IS NOT NULL;

EXPLAIN SELECT date_trunc('month', o.placed_at) AS m, sum(oi.quantity * oi.unit_price)
FROM orders o JOIN order_items oi ON oi.order_id = o.id
WHERE o.status <> 'cancelled' GROUP BY 1 ORDER BY 1;

EXPLAIN SELECT id, sku FROM products WHERE attrs->>'color' = 'blue' AND price < 100 ORDER BY id;

EXPLAIN
SELECT c.country, count(DISTINCT o.id) AS orders, count(*) AS lines,
       sum(oi.quantity * oi.unit_price) AS revenue
FROM customers c
JOIN orders o ON o.customer_id = c.id
JOIN order_items oi ON oi.order_id = o.id
WHERE o.status <> 'cancelled'
GROUP BY c.country
ORDER BY revenue DESC, c.country;

EXPLAIN
SELECT c.name, t.product_id, t.revenue
FROM categories c
CROSS JOIN LATERAL (
    SELECT oi.product_id, sum(oi.quantity * oi.unit_price) AS revenue
    FROM order_items oi JOIN products p ON p.id = oi.product_id
    WHERE p.category_id = c.id
    GROUP BY oi.product_id
    ORDER BY revenue DESC, oi.product_id
    LIMIT 2) t
ORDER BY c.name, t.revenue DESC, t.product_id;

EXPLAIN
SELECT p.id, p.name, p.category_id
FROM products p
WHERE NOT EXISTS (SELECT 1 FROM order_items oi JOIN orders o ON o.id = oi.order_id
                  WHERE oi.product_id = p.id AND o.placed_at >= '2025-12-01'
                    AND o.status = 'delivered')
ORDER BY p.id;

EXPLAIN
SELECT DISTINCT ON (customer_id) customer_id, id, placed_at, status
FROM orders
WHERE customer_id <= 15
ORDER BY customer_id, placed_at DESC;

SELECT id, customer_id, placed_at FROM orders
WHERE status = 'new' AND placed_at >= '2025-06-01' AND placed_at < '2025-06-15'
ORDER BY placed_at;

SELECT id, name FROM customers WHERE lower(name) = 'customer 42';

SELECT count(*), min(id), max(id), sum(id) FROM customers WHERE tags @> ARRAY['vip'];

SELECT id, sku, price FROM products WHERE attrs->>'color' = 'blue' AND price < 100 ORDER BY id;

SELECT c.name, t.product_id, t.revenue
FROM categories c
CROSS JOIN LATERAL (
    SELECT oi.product_id, sum(oi.quantity * oi.unit_price) AS revenue
    FROM order_items oi JOIN products p ON p.id = oi.product_id
    WHERE p.category_id = c.id
    GROUP BY oi.product_id
    ORDER BY revenue DESC, oi.product_id
    LIMIT 2) t
ORDER BY c.name, t.revenue DESC, t.product_id;

SELECT DISTINCT ON (customer_id) customer_id, id, placed_at, status
FROM orders
WHERE customer_id <= 15
ORDER BY customer_id, placed_at DESC;

-- An index-only scan, looked at while it runs.
VACUUM order_items;

EXPLAIN (ANALYZE, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
SELECT product_id, quantity FROM order_items WHERE product_id BETWEEN 30 AND 33 ORDER BY product_id, quantity;

--@ bind DE 2025-03-01 2025-04-01
SELECT o.id, o.status, sum(oi.quantity * oi.unit_price) AS value
FROM orders o JOIN customers c ON c.id = o.customer_id JOIN order_items oi ON oi.order_id = o.id
WHERE c.country = $1 AND o.placed_at >= $2::timestamptz AND o.placed_at < $3::timestamptz
GROUP BY o.id, o.status
ORDER BY value DESC, o.id
LIMIT 8;

--@ binary
SELECT month, country, orders, units, revenue
FROM monthly_sales WHERE month >= '2025-11-01' AND country IN ('FR', 'IN')
ORDER BY month, country;

--@ binary
--@ bind 3
SELECT c.id, c.email, c.credit, c.tags, c.profile, c.signed_up,
       max(o.placed_at) - min(o.placed_at) AS span, avg(oi.quantity)::float8 AS avg_qty,
       array_agg(o.id ORDER BY o.id) FILTER (WHERE oi.line_no = 1) AS orders
FROM customers c JOIN orders o ON o.customer_id = c.id JOIN order_items oi ON oi.order_id = o.id
WHERE c.id <= $1::int
GROUP BY c.id
ORDER BY c.id;

-- ---------------------------------------------------------------------------
-- Data-modifying CTEs move the story along: ship the old paid orders, drop
-- old cancelled ones, and log both in a table of report runs.

CREATE TABLE report_log (
    id    int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind  text NOT NULL,
    n     int NOT NULL,
    ids   bigint[] NOT NULL,
    total numeric
);

WITH shipped AS (
    UPDATE orders SET status = 'shipped', shipped_at = placed_at + interval '2 days'
    WHERE status = 'paid' AND placed_at < '2025-03-01'
    RETURNING id, customer_id),
logged AS (
    INSERT INTO report_log (kind, n, ids, total)
    SELECT 'ship', count(*), array_agg(id ORDER BY id), sum(customer_id) FROM shipped
    RETURNING id, kind, n)
SELECT * FROM logged;

WITH gone AS (
    DELETE FROM orders WHERE status = 'cancelled' AND placed_at < '2025-02-15'
    RETURNING id),
logged AS (
    INSERT INTO report_log (kind, n, ids)
    SELECT 'purge', count(*), coalesce(array_agg(id ORDER BY id), '{}') FROM gone
    RETURNING *)
SELECT id, kind, n, cardinality(ids) AS k, ids[1:5] AS first_ids FROM logged;

SELECT id, kind, n, ids[1:4], total FROM report_log ORDER BY id;

SELECT status, count(*), count(shipped_at) FROM orders GROUP BY status ORDER BY status;

SELECT count(*) AS orphans FROM order_items oi
WHERE NOT EXISTS (SELECT 1 FROM orders o WHERE o.id = oi.order_id);

-- The matview is stale until refreshed.
SELECT sum(orders), sum(revenue) FROM monthly_sales WHERE month < '2025-03-01';

SELECT count(DISTINCT o.id), sum(oi.quantity * oi.unit_price)
FROM orders o JOIN order_items oi ON oi.order_id = o.id
WHERE o.status <> 'cancelled' AND o.placed_at < '2025-03-01';

REFRESH MATERIALIZED VIEW CONCURRENTLY monthly_sales;

SELECT sum(orders), sum(revenue) FROM monthly_sales WHERE month < '2025-03-01';

SELECT month, country, orders, revenue FROM monthly_sales
WHERE month = '2025-01-01' ORDER BY country;

REFRESH MATERIALIZED VIEW monthly_sales;

SELECT month, sum(orders), sum(revenue) FROM monthly_sales GROUP BY month ORDER BY month;

ANALYZE orders, order_items, monthly_sales;

-- Shipping times after the update.
SELECT date_trunc('month', placed_at) AS m, status,
       count(*), round(avg(extract(epoch FROM shipped_at - placed_at) / 3600), 3) AS avg_hours
FROM orders WHERE placed_at < '2025-04-01' AND shipped_at IS NOT NULL
GROUP BY 1, 2 ORDER BY 1, 2;

EXPLAIN SELECT count(*) FROM orders WHERE status = 'shipped' AND shipped_at IS NOT NULL;

EXPLAIN SELECT id, customer_id, placed_at FROM orders
WHERE status = 'new' AND placed_at >= '2025-06-01' AND placed_at < '2025-06-15'
ORDER BY placed_at;

-- ---------------------------------------------------------------------------
-- Planner settings: the same questions with the planner's hands tied.

SET max_parallel_workers_per_gather = 0;
SET enable_hashjoin = off;

EXPLAIN
SELECT c.country, count(DISTINCT o.id) AS orders, count(*) AS lines,
       sum(oi.quantity * oi.unit_price) AS revenue
FROM customers c
JOIN orders o ON o.customer_id = c.id
JOIN order_items oi ON oi.order_id = o.id
WHERE o.status <> 'cancelled'
GROUP BY c.country
ORDER BY revenue DESC, c.country;

SELECT c.country, count(DISTINCT o.id) AS orders, count(*) AS lines,
       sum(oi.quantity * oi.unit_price) AS revenue
FROM customers c
JOIN orders o ON o.customer_id = c.id
JOIN order_items oi ON oi.order_id = o.id
WHERE o.status <> 'cancelled'
GROUP BY c.country
ORDER BY revenue DESC, c.country;

EXPLAIN
SELECT p.id, p.name, p.category_id
FROM products p
WHERE NOT EXISTS (SELECT 1 FROM order_items oi JOIN orders o ON o.id = oi.order_id
                  WHERE oi.product_id = p.id AND o.placed_at >= '2025-12-01'
                    AND o.status = 'delivered')
ORDER BY p.id;

SELECT p.id, p.name, p.category_id
FROM products p
WHERE NOT EXISTS (SELECT 1 FROM order_items oi JOIN orders o ON o.id = oi.order_id
                  WHERE oi.product_id = p.id AND o.placed_at >= '2025-12-01'
                    AND o.status = 'delivered')
ORDER BY p.id;

SET enable_seqscan = off;

EXPLAIN SELECT id FROM products WHERE attrs @> '{"color": "red"}' ORDER BY id;

EXPLAIN SELECT count(*) FROM products WHERE category_id = 7 AND NOT discontinued;

EXPLAIN
SELECT DISTINCT ON (customer_id) customer_id, id, placed_at, status
FROM orders
WHERE customer_id <= 15
ORDER BY customer_id, placed_at DESC;

SELECT id FROM products WHERE attrs @> '{"color": "red"}' AND id < 60 ORDER BY id;

SET work_mem = '64kB';

EXPLAIN SELECT o.status, extract(quarter FROM o.placed_at) AS q, count(*), sum(oi.quantity)
FROM orders o JOIN order_items oi ON oi.order_id = o.id
GROUP BY CUBE (o.status, q)
ORDER BY o.status NULLS LAST, q NULLS LAST;

SELECT o.status, extract(quarter FROM o.placed_at) AS q, count(*), sum(oi.quantity)
FROM orders o JOIN order_items oi ON oi.order_id = o.id
GROUP BY CUBE (o.status, q)
ORDER BY o.status NULLS LAST, q NULLS LAST;

EXPLAIN (ANALYZE, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
SELECT customer_id, count(*), sum(id) FROM orders GROUP BY customer_id ORDER BY sum(id) DESC, customer_id LIMIT 5;

SELECT month, revenue,
       sum(revenue) OVER (ORDER BY month ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS running,
       round(avg(revenue) OVER (ORDER BY month ROWS BETWEEN 2 PRECEDING AND CURRENT ROW), 2) AS ma3
FROM (SELECT date_trunc('month', o.placed_at) AS month, sum(oi.quantity * oi.unit_price) AS revenue
      FROM orders o JOIN order_items oi ON oi.order_id = o.id
      WHERE o.status <> 'cancelled'
      GROUP BY 1) m
ORDER BY month;

SHOW work_mem;

-- SET LOCAL lasts only for its transaction.
BEGIN;
SET LOCAL enable_indexscan = off;
SET LOCAL enable_bitmapscan = off;
EXPLAIN SELECT id, name FROM customers WHERE lower(name) = 'customer 42';
SELECT current_setting('enable_indexscan'), current_setting('enable_bitmapscan');
COMMIT;

SELECT current_setting('enable_indexscan'), current_setting('enable_hashjoin'),
       current_setting('enable_seqscan'), current_setting('work_mem');

RESET ALL;

SELECT current_setting('enable_hashjoin'), current_setting('work_mem'),
       current_setting('max_parallel_workers_per_gather');

EXPLAIN
SELECT c.country, count(DISTINCT o.id) AS orders, count(*) AS lines,
       sum(oi.quantity * oi.unit_price) AS revenue
FROM customers c
JOIN orders o ON o.customer_id = c.id
JOIN order_items oi ON oi.order_id = o.id
WHERE o.status <> 'cancelled'
GROUP BY c.country
ORDER BY revenue DESC, c.country;

-- Dropping the indexes brings the first plans back.
DROP INDEX orders_status_placed_idx, orders_open_idx, customers_lower_name_idx;

EXPLAIN SELECT id, name FROM customers WHERE lower(name) = 'customer 42';

EXPLAIN SELECT id, customer_id, placed_at FROM orders
WHERE status = 'new' AND placed_at >= '2025-06-01' AND placed_at < '2025-06-15'
ORDER BY placed_at;

DROP STATISTICS products_cat_disc;

EXPLAIN SELECT count(*) FROM products WHERE category_id = 7 AND NOT discontinued;

-- The last word: one summary over everything that is left.
SELECT (SELECT count(*) FROM orders) AS orders,
       (SELECT count(*) FROM order_items) AS lines,
       (SELECT sum(quantity * unit_price) FROM order_items) AS revenue,
       (SELECT sum(revenue) FROM monthly_sales) AS mv_revenue,
       (SELECT count(*) FROM report_log) AS runs;
