-- Rules and event triggers.
--
-- A small shop: items in categories, orders against them.  First the rule
-- system: views are tables with an ON SELECT rule, a join view is made
-- writable once with INSTEAD rules and once with an INSTEAD OF trigger and
-- the two are compared, then rules on tables write an audit log and show
-- the classic surprises (a sequence evaluated twice, actions that run
-- before or after the statement, one action per row against one trigger
-- per statement, COPY and MERGE and ON CONFLICT), and rules are renamed,
-- disabled, replaced and dropped.  Then event triggers log every DDL
-- command, every dropped object and every table rewrite to an ordered log
-- that is read back after each scene; one forbids a command, one greets
-- each new session.  The rules and the ordinary event triggers are left in
-- place for pg_dump.

CREATE TABLE categories (id int PRIMARY KEY, title text NOT NULL UNIQUE);
INSERT INTO categories VALUES (1, 'tools'), (2, 'toys'), (3, 'books');
CREATE TABLE items (
    id       int PRIMARY KEY,
    name     text NOT NULL,
    category int NOT NULL REFERENCES categories,
    price    numeric(8,2) NOT NULL,
    stock    int NOT NULL DEFAULT 0
);
INSERT INTO items SELECT g, 'item' || g, g % 3 + 1, g * 1.25, g % 7
FROM generate_series(1, 12) g;

------------------------------------------------------------------------------
-- 1. A view is a relation with an ON SELECT rule.
------------------------------------------------------------------------------

CREATE VIEW cheap_items AS SELECT id, name, price FROM items WHERE price < 5;
SELECT c.relname, c.relkind, c.relhasrules, r.rulename, r.ev_type, r.is_instead, r.ev_enabled
FROM pg_class c LEFT JOIN pg_rewrite r ON r.ev_class = c.oid
WHERE c.relname IN ('items', 'cheap_items') ORDER BY 1;
SELECT pg_get_ruledef(oid, true) FROM pg_rewrite WHERE ev_class = 'cheap_items'::regclass;
--@ error 42809
CREATE RULE "_RETURN" AS ON SELECT TO items DO INSTEAD SELECT * FROM items;
--@ error 55000
CREATE RULE cheap_select AS ON SELECT TO cheap_items DO INSTEAD SELECT id, name, price FROM items;
CREATE OR REPLACE RULE "_RETURN" AS ON SELECT TO cheap_items
    DO INSTEAD SELECT id, name, price FROM items WHERE price < 8;
SELECT * FROM cheap_items ORDER BY id;
SELECT pg_get_viewdef('cheap_items'::regclass, true);

-- CREATE OR REPLACE VIEW may only add columns at the end.
CREATE OR REPLACE VIEW cheap_items AS
    SELECT id, name, price, stock FROM items WHERE price < 8;
--@ error 42P16
CREATE OR REPLACE VIEW cheap_items AS SELECT id, name, stock FROM items WHERE price < 8;
--@ error 42P16
CREATE OR REPLACE VIEW cheap_items AS
    SELECT id, name, price::float8 AS price, stock FROM items WHERE price < 8;
--@ error 42P16
CREATE OR REPLACE VIEW cheap_items AS
    SELECT id, name AS label, price, stock FROM items WHERE price < 8;
SELECT * FROM cheap_items ORDER BY id;

------------------------------------------------------------------------------
-- 2. A join view made writable two ways.
------------------------------------------------------------------------------

CREATE TABLE shelf_log (seq int GENERATED ALWAYS AS IDENTITY, what text, item int, name text);
CREATE VIEW shelf_r AS
    SELECT i.id, i.name, c.title AS category, i.stock
    FROM items i JOIN categories c ON c.id = i.category;
CREATE VIEW shelf_t AS
    SELECT i.id, i.name, c.title AS category, i.stock
    FROM items i JOIN categories c ON c.id = i.category;
--@ error 55000
INSERT INTO shelf_r VALUES (100, 'hammer', 'tools', 5);
--@ error 0A000
CREATE VIEW shelf_checked AS
    SELECT i.id, i.name, c.title FROM items i JOIN categories c ON c.id = i.category
    WITH CHECK OPTION;

-- With rules: one action with RETURNING, one plain, one with two actions.
CREATE RULE shelf_r_ins AS ON INSERT TO shelf_r DO INSTEAD
    INSERT INTO items (id, name, category, price, stock)
    SELECT NEW.id, NEW.name, c.id, 0, NEW.stock FROM categories c WHERE c.title = NEW.category
    RETURNING items.id, items.name,
              (SELECT title FROM categories WHERE id = items.category), items.stock;
CREATE RULE shelf_r_upd AS ON UPDATE TO shelf_r DO INSTEAD
    UPDATE items SET name = NEW.name, stock = NEW.stock WHERE id = OLD.id;
CREATE RULE shelf_r_del AS ON DELETE TO shelf_r DO INSTEAD (
    INSERT INTO shelf_log (what, item, name) VALUES ('rule delete', OLD.id, OLD.name);
    DELETE FROM items WHERE id = OLD.id
);
-- With a trigger.
CREATE FUNCTION shelf_t_write() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        INSERT INTO items (id, name, category, price, stock)
        SELECT NEW.id, NEW.name, c.id, 0, NEW.stock FROM categories c WHERE c.title = NEW.category;
        IF NOT FOUND THEN
            RETURN NULL;
        END IF;
        RETURN NEW;
    ELSIF TG_OP = 'UPDATE' THEN
        UPDATE items SET name = NEW.name, stock = NEW.stock WHERE id = OLD.id;
        RETURN NEW;
    ELSE
        INSERT INTO shelf_log (what, item, name) VALUES ('trigger delete', OLD.id, OLD.name);
        DELETE FROM items WHERE id = OLD.id;
        RETURN OLD;
    END IF;
END $$;
CREATE TRIGGER shelf_t_write INSTEAD OF INSERT OR UPDATE OR DELETE ON shelf_t
    FOR EACH ROW EXECUTE FUNCTION shelf_t_write();

INSERT INTO shelf_r VALUES (101, 'saw', 'tools', 3) RETURNING *;
INSERT INTO shelf_t VALUES (102, 'kite', 'toys', 4) RETURNING *;
INSERT INTO shelf_r VALUES (103, 'ghost', 'no such category', 1);
INSERT INTO shelf_t VALUES (104, 'ghost', 'no such category', 1);
UPDATE shelf_r SET stock = stock + 10 WHERE category = 'toys';
UPDATE shelf_t SET stock = stock + 100 WHERE category = 'toys' RETURNING id, stock;
-- The update rule has no RETURNING list, so the view cannot return rows.
--@ error 0A000
UPDATE shelf_r SET stock = 0 WHERE id = 101 RETURNING *;
DELETE FROM shelf_r WHERE id = 101;
DELETE FROM shelf_t WHERE id = 102 RETURNING *;
SELECT * FROM shelf_r WHERE id > 100 OR category = 'toys' ORDER BY id;
SELECT what, item, name FROM shelf_log ORDER BY seq;

-- RETURNING lists in rules: only in an unconditional INSTEAD rule, and
-- matching the relation's columns.
--@ error 42P17
CREATE OR REPLACE RULE shelf_r_upd AS ON UPDATE TO shelf_r DO INSTEAD
    UPDATE items SET name = NEW.name, stock = NEW.stock WHERE id = OLD.id
    RETURNING items.id, items.name;
--@ error 42P17
CREATE OR REPLACE RULE shelf_r_upd AS ON UPDATE TO shelf_r DO INSTEAD
    UPDATE items SET name = NEW.name, stock = NEW.stock WHERE id = OLD.id
    RETURNING items.id, items.name, items.category, items.stock;
CREATE OR REPLACE RULE shelf_r_upd AS ON UPDATE TO shelf_r DO INSTEAD
    UPDATE items SET name = NEW.name, stock = NEW.stock WHERE id = OLD.id
    RETURNING items.id, items.name, NULL::text, items.stock;
UPDATE shelf_r SET stock = 0 WHERE id IN (1, 4) RETURNING *;
--@ error 0A000
CREATE RULE shelf_r_ins_note AS ON INSERT TO shelf_r DO ALSO
    INSERT INTO shelf_log (what, item) VALUES ('insert', NEW.id) RETURNING *;
--@ error 0A000
CREATE RULE shelf_r_ins_cond AS ON INSERT TO shelf_r WHERE NEW.stock > 0 DO INSTEAD
    INSERT INTO shelf_log (what, item) VALUES ('insert', NEW.id) RETURNING NULL::int, NULL, NULL, NULL::int;

-- A conditional INSTEAD rule alone does not make a view writable.
CREATE VIEW restock AS
    SELECT i.id, i.stock, c.title FROM items i JOIN categories c ON c.id = i.category;
CREATE RULE restock_positive AS ON UPDATE TO restock WHERE NEW.stock >= 0
    DO INSTEAD UPDATE items SET stock = NEW.stock WHERE id = OLD.id;
--@ error 55000
UPDATE restock SET stock = 1 WHERE id = 1;
CREATE RULE restock_otherwise AS ON UPDATE TO restock DO INSTEAD NOTHING;
UPDATE restock SET stock = stock - 100 WHERE id = 2;
UPDATE restock SET stock = 50 WHERE id = 2;
SELECT id, stock FROM items WHERE id IN (1, 2) ORDER BY id;

------------------------------------------------------------------------------
-- 3. Rules on tables.
------------------------------------------------------------------------------

CREATE TABLE orders (id serial PRIMARY KEY, item int NOT NULL, qty int NOT NULL);
CREATE TABLE order_log (
    seq int GENERATED ALWAYS AS IDENTITY, note text, order_id int, item int, qty int,
    orders_now bigint);
-- The log is read and emptied in one go.
CREATE FUNCTION take_order_log()
RETURNS TABLE (note text, order_id int, item int, qty int, orders_now bigint)
LANGUAGE sql AS $$
    WITH gone AS (DELETE FROM order_log RETURNING *)
    SELECT note, order_id, item, qty, orders_now FROM gone ORDER BY seq
$$;

-- NEW.id is the column's default expression, nextval(), evaluated again:
-- the log and the table disagree.  And an INSERT's actions run after it.
CREATE RULE log_order AS ON INSERT TO orders DO ALSO
    INSERT INTO order_log (note, order_id, item, qty, orders_now)
    VALUES ('insert', NEW.id, NEW.item, NEW.qty, (SELECT count(*) FROM orders));
INSERT INTO orders (item, qty) VALUES (1, 2), (3, 1);
SELECT * FROM orders ORDER BY id;
SELECT * FROM take_order_log();

-- A DELETE's actions run before it: they still see the row.
CREATE RULE log_cancel AS ON DELETE TO orders DO ALSO
    INSERT INTO order_log (note, order_id, item, qty, orders_now)
    VALUES ('delete', OLD.id, OLD.item, OLD.qty, (SELECT count(*) FROM orders));
DELETE FROM orders WHERE id = 1;
-- An UPDATE's too; a volatile expression in the SET list is evaluated
-- once for the action and once for the update.
CREATE RULE log_change AS ON UPDATE TO orders WHERE NEW.qty <> OLD.qty DO ALSO
    INSERT INTO order_log (note, order_id, item, qty) VALUES ('change', OLD.id, OLD.item, NEW.qty);
SELECT setseed(0.25);
UPDATE orders SET qty = (random() * 100)::int WHERE id = 2;
SELECT * FROM orders ORDER BY id;
SELECT * FROM take_order_log();

-- Rules fire in the order of their names; renaming changes it.
CREATE RULE a_first AS ON INSERT TO orders DO ALSO
    INSERT INTO order_log (note, order_id) VALUES ('a_first', NEW.item);
INSERT INTO orders (item, qty) VALUES (5, 1);
ALTER RULE a_first ON orders RENAME TO z_last;
INSERT INTO orders (item, qty) VALUES (6, 1);
SELECT * FROM take_order_log();

-- A rule action runs once per row of the statement it rewrites; a
-- statement trigger once per statement, even for no rows.
CREATE FUNCTION note_statement() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO order_log (note) VALUES (TG_OP || ' statement trigger');
    RETURN NULL;
END $$;
CREATE TRIGGER orders_statement AFTER INSERT ON orders
    FOR EACH STATEMENT EXECUTE FUNCTION note_statement();
INSERT INTO orders (item, qty) SELECT g, g FROM generate_series(7, 9) g;
INSERT INTO orders (item, qty) SELECT g, g FROM generate_series(7, 9) g WHERE false;
-- COPY does not go through the rewriter: no rule fires, the trigger does.
COPY orders (item, qty) FROM STDIN;
10	1
11	2
\.
SELECT * FROM take_order_log();
SELECT * FROM orders ORDER BY id;

-- Neither ON CONFLICT nor MERGE goes with rules.
--@ error 0A000
INSERT INTO orders (id, item, qty) VALUES (2, 1, 1) ON CONFLICT (id) DO NOTHING;
--@ error 0A000
MERGE INTO orders o USING (VALUES (2, 9)) s(id, qty) ON o.id = s.id
WHEN MATCHED THEN UPDATE SET qty = s.qty;
-- What the rewriter makes of a statement: one plan per query.
EXPLAIN (COSTS OFF) INSERT INTO orders (item, qty) VALUES (1, 1);
EXPLAIN (COSTS OFF) DELETE FROM orders WHERE id = 2;
EXPLAIN (COSTS OFF) UPDATE shelf_r SET stock = 1 WHERE id = 3;

-- Rule actions run with the rights of the rule's owner; a trigger
-- function with those of the user, unless it is SECURITY DEFINER.
CREATE ROLE clerk LOGIN;
GRANT SELECT, INSERT, UPDATE, DELETE ON orders TO clerk;
GRANT USAGE ON SEQUENCE orders_id_seq TO clerk;
SET ROLE clerk;
--@ error 42501
INSERT INTO orders (item, qty) VALUES (12, 3);
--@ error 42501
INSERT INTO order_log (note) VALUES ('forged');
RESET ROLE;
ALTER FUNCTION note_statement() SECURITY DEFINER;
SET ROLE clerk;
INSERT INTO orders (item, qty) VALUES (12, 3);
--@ error 42501
SELECT * FROM take_order_log();
RESET ROLE;
SELECT * FROM take_order_log();

-- Rewriting that never ends.
CREATE TABLE ping (n int);
CREATE TABLE pong (n int);
CREATE RULE ping_to_pong AS ON INSERT TO ping DO INSTEAD INSERT INTO pong VALUES (NEW.n);
CREATE RULE pong_to_ping AS ON INSERT TO pong DO INSTEAD INSERT INTO ping VALUES (NEW.n + 1);
--@ error 42P17
INSERT INTO ping VALUES (1);
DROP RULE pong_to_ping ON pong;
--@ error 42704
DROP RULE pong_to_ping ON pong;
DROP RULE IF EXISTS pong_to_ping ON pong;
INSERT INTO ping VALUES (1);
SELECT (SELECT count(*) FROM ping) AS ping, (SELECT n FROM pong) AS pong;

-- A rule that swallows: DELETE does nothing.
CREATE RULE keep_categories AS ON DELETE TO categories DO INSTEAD NOTHING;
DELETE FROM categories WHERE id = 3;
SELECT count(*) FROM categories;

-- Disabled, replica-only and always-on rules.
ALTER TABLE orders DISABLE RULE log_order;
INSERT INTO orders (item, qty) VALUES (20, 1);
ALTER TABLE orders ENABLE REPLICA RULE log_order;
INSERT INTO orders (item, qty) VALUES (21, 1);
SET session_replication_role = replica;
INSERT INTO orders (item, qty) VALUES (22, 1);
RESET session_replication_role;
ALTER TABLE orders ENABLE ALWAYS RULE z_last;
SET session_replication_role = replica;
INSERT INTO orders (item, qty) VALUES (23, 1);
RESET session_replication_role;
ALTER TABLE orders ENABLE RULE log_order;
SELECT * FROM take_order_log();
SELECT c.relname, r.rulename, r.ev_type, r.is_instead, r.ev_enabled
FROM pg_rewrite r JOIN pg_class c ON c.oid = r.ev_class
WHERE c.relnamespace = 'public'::regnamespace ORDER BY 1, 2;

------------------------------------------------------------------------------
-- 4. Event triggers: the log and the functions that write it.
------------------------------------------------------------------------------

CREATE TABLE ddl_log (seq int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
                      event text, tag text, detail text);
CREATE FUNCTION log_start() RETURNS event_trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO ddl_log (event, tag) VALUES (TG_EVENT, TG_TAG);
END $$;
CREATE FUNCTION log_end() RETURNS event_trigger LANGUAGE plpgsql AS $$
DECLARE r record;
BEGIN
    FOR r IN SELECT * FROM pg_event_trigger_ddl_commands() LOOP
        INSERT INTO ddl_log (event, tag, detail) VALUES (TG_EVENT, r.command_tag,
            format('%s %s %s %s ext=%s', r.classid::regclass, r.object_type,
                   r.schema_name, r.object_identity, r.in_extension));
    END LOOP;
END $$;
CREATE FUNCTION log_drop() RETURNS event_trigger LANGUAGE plpgsql AS $$
DECLARE r record;
BEGIN
    FOR r IN SELECT * FROM pg_event_trigger_dropped_objects() LOOP
        INSERT INTO ddl_log (event, tag, detail) VALUES (TG_EVENT, TG_TAG,
            format('%s %s original=%s normal=%s names=%s args=%s', r.object_type,
                   r.object_identity, r.original, r.normal, r.address_names, r.address_args));
    END LOOP;
END $$;
CREATE FUNCTION log_rewrite() RETURNS event_trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO ddl_log (event, tag, detail) VALUES (TG_EVENT, TG_TAG,
        format('%s reason %s', pg_event_trigger_table_rewrite_oid()::regclass,
               pg_event_trigger_table_rewrite_reason()));
END $$;
-- The log is read and emptied after each scene.
CREATE FUNCTION read_log() RETURNS TABLE (seq int, event text, tag text, detail text)
LANGUAGE sql AS $$
    WITH gone AS (DELETE FROM ddl_log RETURNING *)
    SELECT seq, event, tag, detail FROM gone ORDER BY seq
$$;

--@ error 42P17
CREATE EVENT TRIGGER bad ON ddl_command_start EXECUTE FUNCTION shelf_t_write();
--@ error 42601
CREATE EVENT TRIGGER bad ON ddl_command_middle EXECUTE FUNCTION log_start();
CREATE EVENT TRIGGER et_start ON ddl_command_start EXECUTE FUNCTION log_start();
CREATE EVENT TRIGGER et_end ON ddl_command_end EXECUTE FUNCTION log_end();
CREATE EVENT TRIGGER et_drop ON sql_drop EXECUTE FUNCTION log_drop();
CREATE EVENT TRIGGER et_rewrite ON table_rewrite EXECUTE FUNCTION log_rewrite();
SELECT evtname, evtevent, evtowner::regrole, evtfoid::regproc, evtenabled, evttags
FROM pg_event_trigger ORDER BY evtname;
-- Creating them fired nothing.
SELECT * FROM read_log();

------------------------------------------------------------------------------
-- 5. What the triggers see.
------------------------------------------------------------------------------

CREATE TABLE gadgets (id int PRIMARY KEY, name varchar(20), weight int);
CREATE INDEX gadgets_name ON gadgets (name);
ALTER TABLE gadgets ADD COLUMN colour text, ALTER COLUMN weight SET NOT NULL;
CREATE VIEW heavy_gadgets AS SELECT * FROM gadgets WHERE weight > 10;
CREATE FUNCTION gadget_count() RETURNS bigint LANGUAGE sql RETURN (SELECT count(*) FROM gadgets);
GRANT SELECT ON gadgets TO clerk;
COMMENT ON TABLE gadgets IS 'things';
SELECT * FROM read_log();

-- Commands from an extension's script say so.
CREATE EXTENSION tsm_system_rows;
SELECT * FROM read_log();

-- Dropped objects: what was named and what went with it.
DROP VIEW heavy_gadgets;
ALTER TABLE gadgets DROP COLUMN colour;
DROP INDEX gadgets_name;
SELECT * FROM read_log();
-- Which forms of ALTER TABLE rewrite the table.
INSERT INTO gadgets SELECT g, 'gadget' || g, g * 3 FROM generate_series(1, 20) g;
ALTER TABLE gadgets ALTER COLUMN name TYPE varchar(40);
ALTER TABLE gadgets ALTER COLUMN name TYPE text;
ALTER TABLE gadgets ADD COLUMN price numeric DEFAULT 9.99;
ALTER TABLE gadgets ALTER COLUMN weight TYPE bigint;
ALTER TABLE gadgets ADD COLUMN serial_no int DEFAULT nextval('orders_id_seq');
ALTER TABLE gadgets SET UNLOGGED;
ALTER TABLE gadgets SET LOGGED;
ALTER TABLE gadgets ALTER COLUMN price TYPE numeric(6,2), ALTER COLUMN weight TYPE int;
SELECT * FROM read_log();
SELECT id, name, weight, price, serial_no FROM gadgets WHERE id IN (1, 20) ORDER BY id;

DROP EXTENSION tsm_system_rows;
SELECT * FROM read_log();
CREATE SCHEMA scratch;
CREATE TABLE scratch.notes (id int PRIMARY KEY, body text);
CREATE VIEW scratch.recent AS SELECT * FROM scratch.notes WHERE id > 10;
CREATE FUNCTION scratch.add(a int, b int) RETURNS int LANGUAGE sql RETURN a + b;
CREATE TYPE scratch.mood AS ENUM ('ok', 'meh');
SELECT count(*) FROM read_log();
DROP SCHEMA scratch CASCADE;
SELECT * FROM read_log();

-- DROP OWNED, and roles, which are shared objects: no event at all.
-- Event trigger functions run as the user who issued the command.
CREATE ROLE temp_owner;
GRANT CREATE ON SCHEMA public TO temp_owner;
SET ROLE temp_owner;
--@ error 42501
CREATE TABLE owned_by_temp (id int);
RESET ROLE;
ALTER FUNCTION log_start() SECURITY DEFINER;
ALTER FUNCTION log_end() SECURITY DEFINER;
ALTER FUNCTION log_drop() SECURITY DEFINER;
SET ROLE temp_owner;
CREATE TABLE owned_by_temp (id int);
CREATE SEQUENCE owned_seq;
RESET ROLE;
SELECT * FROM read_log();
DROP OWNED BY temp_owner;
ALTER ROLE temp_owner NOLOGIN;
DROP ROLE temp_owner;
SELECT * FROM read_log();

------------------------------------------------------------------------------
-- 6. Filters, order, and a trigger that says no.
------------------------------------------------------------------------------

CREATE FUNCTION log_short() RETURNS event_trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO ddl_log (event, tag, detail) VALUES (TG_EVENT, TG_TAG, 'short');
END $$;
--@ error 0A000
CREATE EVENT TRIGGER only_indexes ON ddl_command_end
    WHEN TAG IN ('CREATE INDEX', 'CREATE EVENT TRIGGER') EXECUTE FUNCTION log_short();
--@ error 42601
CREATE EVENT TRIGGER only_indexes ON ddl_command_end
    WHEN TAG IN ('CREATE INDEX', 'MAKE INDEX') EXECUTE FUNCTION log_short();
--@ error 0A000
CREATE EVENT TRIGGER only_indexes ON ddl_command_end
    WHEN TAG IN ('create role') EXECUTE FUNCTION log_short();
--@ error 42601
CREATE EVENT TRIGGER only_indexes ON ddl_command_end
    WHEN context IN ('top') EXECUTE FUNCTION log_short();
-- Several triggers on one event fire in name order.
CREATE EVENT TRIGGER a_only_indexes ON ddl_command_end
    WHEN TAG IN ('create index', 'DROP INDEX') EXECUTE FUNCTION log_short();
CREATE EVENT TRIGGER zz_only_indexes ON ddl_command_start
    WHEN TAG IN ('CREATE INDEX') EXECUTE FUNCTION log_short();
CREATE INDEX gadgets_weight ON gadgets (weight);
ALTER TABLE gadgets ADD COLUMN note text;
SELECT * FROM read_log();

-- An exception in a trigger aborts the command and everything it logged.
CREATE FUNCTION forbid() RETURNS event_trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION '% is not allowed here', TG_TAG USING ERRCODE = 'insufficient_privilege',
        HINT = 'Ask the owner of event trigger no_table_drops.';
END $$;
CREATE EVENT TRIGGER no_table_drops ON ddl_command_start WHEN TAG IN ('DROP TABLE')
    EXECUTE FUNCTION forbid();
--@ error 42501
DROP TABLE gadgets;
--@ error 42501
DROP TABLE IF EXISTS no_such_table;
SELECT count(*) FROM gadgets;
SELECT * FROM read_log();
-- A rolled-back transaction leaves nothing in the log either.
BEGIN;
CREATE TABLE fleeting (id int);
SAVEPOINT s;
CREATE INDEX fleeting_id ON fleeting (id);
ROLLBACK TO SAVEPOINT s;
SELECT seq, event, tag, detail FROM ddl_log ORDER BY seq;
ROLLBACK;
SELECT * FROM read_log();

------------------------------------------------------------------------------
-- 7. Turning them off and on.
------------------------------------------------------------------------------

ALTER EVENT TRIGGER no_table_drops DISABLE;
ALTER EVENT TRIGGER zz_only_indexes ENABLE REPLICA;
ALTER EVENT TRIGGER a_only_indexes ENABLE ALWAYS;
ALTER EVENT TRIGGER et_end RENAME TO et_finish;
CREATE ROLE et_admin SUPERUSER;
--@ error 42501
ALTER EVENT TRIGGER et_finish OWNER TO clerk;
ALTER EVENT TRIGGER et_finish OWNER TO et_admin;
COMMENT ON EVENT TRIGGER et_finish IS 'what each DDL command did';
SELECT evtname, evtevent, evtowner::regrole, evtenabled, evttags,
       obj_description(oid, 'pg_event_trigger')
FROM pg_event_trigger ORDER BY evtname;
-- None of that fired anything.
SELECT * FROM read_log();
CREATE TABLE doomed (id int);
DROP TABLE doomed;
CREATE INDEX gadgets_name_idx ON gadgets (name);
SELECT * FROM read_log();
SET session_replication_role = replica;
CREATE INDEX gadgets_price_idx ON gadgets (price);
RESET session_replication_role;
SELECT * FROM read_log();
SET event_triggers = off;
CREATE TABLE unseen (id int);
DROP TABLE unseen;
RESET event_triggers;
SELECT * FROM read_log();
--@ error 2BP01
DROP ROLE et_admin;

-- An event trigger depends on its function.
--@ error 2BP01
DROP FUNCTION log_short();
DROP EVENT TRIGGER zz_only_indexes;
DROP FUNCTION log_short() CASCADE;
DROP EVENT TRIGGER IF EXISTS zz_only_indexes;
SELECT * FROM read_log();
SELECT evtname, evtevent, evtenabled FROM pg_event_trigger ORDER BY evtname;

------------------------------------------------------------------------------
-- 8. Login triggers.
------------------------------------------------------------------------------

-- Every new session runs it, so it must not fail; it is gone before the
-- end of the test, when the runner connects for its own checks.
CREATE TABLE logins (seq int GENERATED ALWAYS AS IDENTITY, who text, app text);
CREATE FUNCTION greet() RETURNS event_trigger LANGUAGE plpgsql SECURITY DEFINER AS $$
BEGIN
    INSERT INTO logins (who, app) VALUES (session_user, current_setting('application_name'));
END $$;
CREATE EVENT TRIGGER greet ON login EXECUTE FUNCTION greet();
SELECT datname, dathasloginevt FROM pg_database WHERE datname = 'postgres';
--@ session visitor
SELECT count(*) FROM logins;
--@ session clerk_session user=clerk
SELECT current_user;
--@ disconnect clerk_session
--@ session main
SELECT who, app FROM logins ORDER BY seq;
ALTER EVENT TRIGGER greet DISABLE;
--@ session visitor2
SELECT 1;
--@ session main
SELECT who, app FROM logins ORDER BY seq;
DROP EVENT TRIGGER greet;
-- The flag goes away with the next login that finds no trigger.
SELECT datname, dathasloginevt FROM pg_database WHERE datname = 'postgres';
--@ session visitor3
SELECT 1;
--@ session main
SELECT datname, dathasloginevt FROM pg_database WHERE datname = 'postgres';
--@ disconnect visitor
--@ disconnect visitor2
--@ disconnect visitor3
SELECT * FROM read_log();
