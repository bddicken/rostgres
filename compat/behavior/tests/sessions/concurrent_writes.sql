-- What a writer does after it has waited for another writer: the re-check
-- of READ COMMITTED, the serialization failures of REPEATABLE READ and
-- SERIALIZABLE, unique and exclusion constraints, foreign keys, MERGE, a
-- row moved to another partition, a queue worked with SKIP LOCKED,
-- sequences, and serializable transactions.
--
-- Sessions: main (superuser, the observer), a, b, c, w1, w2, w3.
-- A statement that another session's step releases is sent with --@ async
-- and collected with --@ await after that step.

CREATE EXTENSION pageinspect;
CREATE EXTENSION btree_gist;

CREATE TABLE acct (id int PRIMARY KEY, owner text NOT NULL, balance int NOT NULL);
INSERT INTO acct VALUES (1, 'ann', 100), (2, 'ben', 200), (3, 'cat', 300),
                        (4, 'dan', 400), (5, 'eve', 500);

-- The line pointers and tuple headers of acct's only page.
CREATE VIEW acct_page AS
SELECT lp, lp_flags, t_xmin::text AS xmin, t_xmax::text AS xmax, t_ctid,
       (t_infomask2 & 16384) <> 0 AS hot_updated,
       (t_infomask2 & 32768) <> 0 AS heap_only,
       (t_infomask2 & 8192) <> 0 AS keys_updated,
       (t_infomask & 128) <> 0 AS lock_only
FROM heap_page_items(get_raw_page('acct', 0))
ORDER BY lp;

SELECT ctid, xmin::text, xmax::text, * FROM acct ORDER BY id;

-- ---------------------------------------------------------------------
-- READ COMMITTED.  A writer that finds its row being changed waits, then
-- re-checks its WHERE clause against the newest version of that row.
-- The row still matches: the update applies to the new version.
--@ session a
BEGIN;
UPDATE acct SET balance = balance + 50 WHERE id = 1;
--@ session b
--@ async
UPDATE acct SET balance = balance * 2 WHERE id = 1 AND balance >= 100
RETURNING id, balance;
--@ session main
SELECT ctid, xmin::text, xmax::text, * FROM acct WHERE id = 1;
--@ session a
COMMIT;
--@ await b
--@ session main
SELECT ctid, xmin::text, xmax::text, * FROM acct WHERE id = 1;
SELECT * FROM acct_page;

-- The row no longer matches: it is left alone; the others are updated.
--@ session a
BEGIN;
UPDATE acct SET balance = 50 WHERE id = 2;
--@ session b
--@ async
UPDATE acct SET owner = upper(owner) WHERE balance >= 150 RETURNING id, owner, balance;
--@ session a
COMMIT;
--@ await b
--@ session main
SELECT id, owner, balance FROM acct ORDER BY id;

-- The row was deleted: nothing to update or lock.
--@ session a
BEGIN;
DELETE FROM acct WHERE id = 4;
--@ session b
--@ async
UPDATE acct SET balance = balance + 1 WHERE id = 4 RETURNING id, balance;
--@ session c
--@ async
SELECT id, balance FROM acct WHERE id >= 3 ORDER BY id FOR UPDATE;
--@ session a
COMMIT;
--@ await b
--@ await c

-- An update that waits on a transaction that rolls back goes on with the
-- version it saw first.
--@ session a
BEGIN;
UPDATE acct SET balance = 0 WHERE id = 5;
--@ session b
--@ async
UPDATE acct SET balance = balance - 1 WHERE id = 5 AND balance > 100 RETURNING id, balance;
--@ session a
ROLLBACK;
--@ await b
--@ session main
SELECT ctid, xmin::text, xmax::text, * FROM acct ORDER BY id;
SELECT * FROM acct_page;

-- The documentation's example: every hit counter goes up by one while
-- another session deletes the rows with ten hits.  The row that had ten
-- has eleven by the time the delete may look again, and the row that now
-- has ten was never a candidate.
CREATE TABLE web (page int PRIMARY KEY, hits int NOT NULL);
INSERT INTO web VALUES (1, 9), (2, 10);
--@ session a
BEGIN;
UPDATE web SET hits = hits + 1;
--@ session b
--@ async
DELETE FROM web WHERE hits = 10 RETURNING *;
--@ session a
COMMIT;
--@ await b
--@ session main
SELECT * FROM web ORDER BY page;

-- UPDATE ... FROM: only the target row is fetched again; the joined row
-- is the version the statement first saw.
CREATE TABLE price (item text PRIMARY KEY, price int NOT NULL);
CREATE TABLE stock (item text PRIMARY KEY, qty int NOT NULL, value int);
INSERT INTO price VALUES ('bolt', 2), ('nut', 5), ('gear', 40);
INSERT INTO stock VALUES ('bolt', 10, NULL), ('nut', 3, NULL), ('gear', 1, NULL);
--@ session a
BEGIN;
UPDATE stock SET qty = 7 WHERE item = 'nut';
UPDATE price SET price = 6 WHERE item = 'nut';
UPDATE stock SET item = 'cog' WHERE item = 'gear';
--@ session b
--@ async
UPDATE stock s SET value = s.qty * p.price
FROM price p WHERE p.item = s.item
RETURNING s.item, s.qty, p.price, s.value;
--@ session a
COMMIT;
--@ await b
--@ session main
SELECT s.item, s.qty, p.price, s.value FROM stock s LEFT JOIN price p USING (item) ORDER BY 1;

-- A sub-select is evaluated once, before the wait.
--@ session a
BEGIN;
UPDATE acct SET balance = 1000 WHERE id = 3;
--@ session b
--@ async
UPDATE acct SET balance = (SELECT max(balance) FROM acct) + 1 WHERE id = 3
RETURNING id, balance;
--@ session a
COMMIT;
--@ await b
--@ session main
SELECT id, balance FROM acct ORDER BY id;

-- SELECT ... ORDER BY ... FOR UPDATE sorts before it locks: a row changed
-- meanwhile comes back with its new value in its old place.  With LIMIT,
-- a row deleted meanwhile is passed over for the next one.
--@ session a
BEGIN;
UPDATE acct SET balance = 1 WHERE id = 5;
--@ session b
--@ async
SELECT id, balance FROM acct ORDER BY balance FOR UPDATE;
--@ session a
COMMIT;
--@ await b
--@ session a
BEGIN;
DELETE FROM acct WHERE id = 3;
--@ session b
--@ async
SELECT id, balance FROM acct ORDER BY balance DESC LIMIT 1 FOR UPDATE;
--@ session a
COMMIT;
--@ await b
--@ session main
SELECT ctid, xmin::text, xmax::text, * FROM acct ORDER BY id;

-- ---------------------------------------------------------------------
-- REPEATABLE READ.  The same waits end in a serialization failure if the
-- other transaction commits a change, and succeed if it rolls back or
-- only locked the row.
INSERT INTO acct VALUES (6, 'fay', 600), (7, 'gus', 700), (8, 'hal', 800);
--@ session b
BEGIN ISOLATION LEVEL REPEATABLE READ;
SELECT id, balance FROM acct WHERE id >= 6 ORDER BY id;
--@ session a
BEGIN;
UPDATE acct SET balance = balance + 1 WHERE id = 6;
--@ session b
--@ error 40001
--@ async
UPDATE acct SET balance = balance - 1 WHERE id = 6;
--@ session a
COMMIT;
--@ await b
--@ session b
ROLLBACK;

BEGIN ISOLATION LEVEL REPEATABLE READ;
SELECT id, balance FROM acct WHERE id >= 6 ORDER BY id;
--@ session a
BEGIN;
DELETE FROM acct WHERE id = 7;
--@ session b
--@ error 40001
--@ async
UPDATE acct SET balance = balance - 1 WHERE id = 7;
--@ session a
COMMIT;
--@ await b
--@ session b
ROLLBACK;

BEGIN ISOLATION LEVEL REPEATABLE READ;
SELECT id, balance FROM acct WHERE id >= 6 ORDER BY id;
--@ session a
BEGIN;
UPDATE acct SET balance = 0 WHERE id = 8;
--@ session b
--@ async
UPDATE acct SET balance = balance - 1 WHERE id = 8 RETURNING id, balance;
--@ session a
ROLLBACK;
--@ await b
--@ session a
BEGIN;
SELECT id FROM acct WHERE id = 6 FOR SHARE;
--@ session b
--@ async
UPDATE acct SET balance = balance - 1 WHERE id = 6 RETURNING id, balance;
--@ session a
COMMIT;
--@ await b
--@ session b
COMMIT;
--@ session a
BEGIN;
UPDATE acct SET owner = 'FAY' WHERE id = 6;
--@ session c
BEGIN ISOLATION LEVEL REPEATABLE READ;
SELECT count(*) FROM acct;
--@ error 40001
--@ async
SELECT id, owner FROM acct WHERE id = 6 FOR UPDATE;
--@ session a
COMMIT;
--@ await c
--@ session c
ROLLBACK;

-- SERIALIZABLE: the same failure for the same wait.
--@ session b
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT id, balance FROM acct WHERE id = 8;
--@ session a
BEGIN;
UPDATE acct SET balance = balance + 5 WHERE id = 8;
--@ session b
--@ error 40001
--@ async
UPDATE acct SET balance = balance + 7 WHERE id = 8;
--@ session a
COMMIT;
--@ await b
--@ session b
ROLLBACK;
--@ session main
SELECT ctid, xmin::text, xmax::text, * FROM acct ORDER BY id;
SELECT * FROM acct_page;

-- ---------------------------------------------------------------------
-- Unique keys.  The second inserter of a key waits for the first, then
-- fails if it committed or goes ahead if it rolled back.
CREATE TABLE uk (k int PRIMARY KEY, v text NOT NULL);
--@ session a
BEGIN;
INSERT INTO uk VALUES (1, 'a');
--@ session b
--@ error 23505
--@ async
INSERT INTO uk VALUES (1, 'b');
--@ session a
COMMIT;
--@ await b
--@ session a
BEGIN;
INSERT INTO uk VALUES (2, 'a');
--@ session b
--@ async
INSERT INTO uk VALUES (2, 'b') RETURNING *;
--@ session a
ROLLBACK;
--@ await b

-- ON CONFLICT waits too, then acts on the committed row.
--@ session a
BEGIN;
INSERT INTO uk VALUES (3, 'a'), (4, 'a');
--@ session b
--@ async
INSERT INTO uk VALUES (3, 'b') ON CONFLICT DO NOTHING RETURNING *;
--@ session c
--@ async
INSERT INTO uk VALUES (4, 'c') ON CONFLICT (k) DO UPDATE SET v = uk.v || '+' || excluded.v
RETURNING *;
--@ session a
COMMIT;
--@ await b
--@ await c
-- in REPEATABLE READ, a conflicting row the snapshot cannot see is an error
--@ session b
BEGIN ISOLATION LEVEL REPEATABLE READ;
SELECT count(*) FROM uk;
--@ session a
BEGIN;
INSERT INTO uk VALUES (5, 'a');
--@ session b
--@ error 40001
--@ async
INSERT INTO uk VALUES (5, 'b') ON CONFLICT (k) DO UPDATE SET v = 'b';
--@ session a
COMMIT;
--@ await b
--@ session b
ROLLBACK;
--@ session main
SELECT ctid, xmin::text, * FROM uk ORDER BY k;

-- A deferred unique constraint does not wait at the insert; the check at
-- commit does.
CREATE TABLE du (k int UNIQUE DEFERRABLE INITIALLY DEFERRED, who text);
--@ session a
BEGIN;
INSERT INTO du VALUES (1, 'a');
--@ session b
BEGIN;
INSERT INTO du VALUES (1, 'b');
--@ error 23505
--@ async
COMMIT;
--@ session a
COMMIT;
--@ await b
--@ session main
SELECT * FROM du ORDER BY k, who;

-- An exclusion constraint waits the same way.
CREATE TABLE booking (room int, during int4range,
                      EXCLUDE USING gist (room WITH =, during WITH &&));
--@ session a
BEGIN;
INSERT INTO booking VALUES (1, '[1,5)'), (2, '[1,5)');
--@ session b
--@ error 23P01
--@ async
INSERT INTO booking VALUES (1, '[3,8)');
--@ session a
COMMIT;
--@ await b
--@ session a
BEGIN;
DELETE FROM booking WHERE room = 2;
--@ session b
INSERT INTO booking VALUES (2, '[6,9)');
--@ async
INSERT INTO booking VALUES (2, '[2,3)') RETURNING *;
--@ session a
COMMIT;
--@ await b
--@ session main
SELECT * FROM booking ORDER BY room, during;

-- ---------------------------------------------------------------------
-- Foreign keys.  Inserting a child takes a key-share lock on its parent.
CREATE TABLE parent (id int PRIMARY KEY, name text NOT NULL);
CREATE TABLE child (id int PRIMARY KEY, pid int REFERENCES parent);
INSERT INTO parent SELECT g, 'p' || g FROM generate_series(1, 6) g;
-- the parent is being deleted, or its key changed
--@ session a
BEGIN;
DELETE FROM parent WHERE id = 1;
UPDATE parent SET id = 20 WHERE id = 2;
UPDATE parent SET id = 30 WHERE id = 3;
--@ session b
--@ error 23503
--@ async
INSERT INTO child VALUES (1, 1);
--@ session c
--@ error 23503
--@ async
INSERT INTO child VALUES (2, 2);
--@ session main
SELECT application_name, state, wait_event_type, wait_event
FROM pg_stat_activity WHERE application_name IN ('b', 'c') ORDER BY 1;
--@ session a
COMMIT;
--@ await b
--@ await c
--@ session a
BEGIN;
UPDATE parent SET id = 31 WHERE id = 30;
--@ session b
--@ async
INSERT INTO child VALUES (3, 30) RETURNING *;
--@ session a
ROLLBACK;
--@ await b
-- the child is being inserted while its parent is deleted
--@ session a
BEGIN;
INSERT INTO child VALUES (4, 4), (5, 5);
--@ session b
--@ error 23503
--@ async
DELETE FROM parent WHERE id = 4;
--@ session a
COMMIT;
--@ await b
--@ session a
BEGIN;
INSERT INTO child VALUES (6, 6);
--@ session b
--@ async
DELETE FROM parent WHERE id = 6 RETURNING *;
--@ session a
ROLLBACK;
--@ await b
-- a key share lets a change to a non-key column through at once
--@ session a
BEGIN;
INSERT INTO child VALUES (7, 20);
--@ session b
--@ async
UPDATE parent SET name = 'renamed' WHERE id = 20 RETURNING *;
--@ await b
--@ session b
--@ error 23503
--@ async
UPDATE parent SET id = 21 WHERE id = 20;
--@ session a
COMMIT;
--@ await b
--@ session main
SELECT * FROM parent ORDER BY id;
SELECT * FROM child ORDER BY id;

-- ---------------------------------------------------------------------
-- MERGE re-evaluates its join and its WHEN conditions after a wait.
CREATE TABLE inv (item text PRIMARY KEY, qty int NOT NULL);
CREATE TABLE delivery (item text, qty int);
INSERT INTO inv VALUES ('bolt', 10), ('nut', 10), ('gear', 1);
INSERT INTO delivery VALUES ('bolt', 5), ('nut', 5), ('gear', 1);
--@ session a
BEGIN;
UPDATE inv SET qty = qty - 8 WHERE item = 'nut';
DELETE FROM inv WHERE item = 'gear';
--@ session b
--@ async
MERGE INTO inv i USING delivery d ON i.item = d.item
WHEN MATCHED AND i.qty + d.qty > 12 THEN UPDATE SET qty = 12
WHEN MATCHED THEN UPDATE SET qty = i.qty + d.qty
WHEN NOT MATCHED THEN INSERT VALUES (d.item, d.qty)
RETURNING merge_action(), d.item, i.qty;
--@ session a
COMMIT;
--@ await b
--@ session a
BEGIN;
UPDATE inv SET qty = 0 WHERE item = 'bolt';
--@ session b
--@ async
MERGE INTO inv i USING delivery d ON i.item = d.item AND d.item = 'bolt'
WHEN MATCHED AND i.qty = 0 THEN DELETE
WHEN MATCHED THEN UPDATE SET qty = i.qty - 1
RETURNING merge_action(), i.item, i.qty;
--@ session a
COMMIT;
--@ await b
--@ session main
SELECT * FROM inv ORDER BY item;

-- ---------------------------------------------------------------------
-- An update that moves a row to another partition: whoever waited on the
-- row cannot follow it.
CREATE TABLE ord (id int, region text, amount int) PARTITION BY LIST (region);
CREATE TABLE ord_east PARTITION OF ord FOR VALUES IN ('east');
CREATE TABLE ord_west PARTITION OF ord FOR VALUES IN ('west');
INSERT INTO ord VALUES (1, 'east', 10), (2, 'east', 20), (3, 'east', 30);
--@ session a
BEGIN;
UPDATE ord SET region = 'west' WHERE id IN (1, 2, 3);
--@ session b
--@ error 40001
--@ async
UPDATE ord SET amount = amount + 1 WHERE id = 1;
--@ session c
--@ error 40001
--@ async
SELECT * FROM ord WHERE id = 2 FOR UPDATE;
--@ session a
COMMIT;
--@ await b
--@ await c
--@ session a
BEGIN;
UPDATE ord SET region = 'east' WHERE id = 3;
--@ session b
--@ error 40001
--@ async
DELETE FROM ord WHERE id = 3;
--@ session a
COMMIT;
--@ await b
--@ session main
SELECT tableoid::regclass, * FROM ord ORDER BY id;

-- ---------------------------------------------------------------------
-- A job queue with three workers.  SKIP LOCKED never waits; without it a
-- worker waits for the row and then takes the next one that still
-- matches.
CREATE TABLE jobs (id int PRIMARY KEY, state text NOT NULL DEFAULT 'new', worker text);
INSERT INTO jobs (id) SELECT generate_series(1, 7);
--@ session w1
BEGIN;
SELECT id FROM jobs WHERE state = 'new' ORDER BY id LIMIT 2 FOR UPDATE SKIP LOCKED;
--@ session w2
BEGIN;
SELECT id FROM jobs WHERE state = 'new' ORDER BY id LIMIT 2 FOR UPDATE SKIP LOCKED;
--@ session w3
BEGIN;
SELECT id FROM jobs WHERE state = 'new' ORDER BY id LIMIT 2 FOR UPDATE SKIP LOCKED;
--@ session w2
UPDATE jobs SET state = 'done', worker = current_setting('application_name') WHERE id IN (3, 4);
COMMIT;
--@ session w1
-- w1 gives up its jobs
ROLLBACK;
--@ session w2
BEGIN;
UPDATE jobs SET state = 'done', worker = current_setting('application_name')
WHERE id = (SELECT id FROM jobs WHERE state = 'new' ORDER BY id LIMIT 1 FOR UPDATE SKIP LOCKED)
RETURNING id, worker;
--@ session w1
--@ async
UPDATE jobs SET state = 'done', worker = current_setting('application_name')
WHERE id = (SELECT id FROM jobs WHERE state = 'new' ORDER BY id LIMIT 1 FOR UPDATE)
RETURNING id, worker;
--@ session main
SELECT application_name, state,
       CASE WHEN state = 'active' THEN wait_event_type END AS wait_event_type,
       CASE WHEN state = 'active' THEN wait_event END AS wait_event
FROM pg_stat_activity WHERE application_name LIKE 'w_' ORDER BY 1;
--@ session w2
COMMIT;
--@ await w1
--@ session w3
UPDATE jobs SET state = 'done', worker = current_setting('application_name') WHERE id IN (5, 6);
COMMIT;
--@ session main
SELECT * FROM jobs ORDER BY id;

-- ---------------------------------------------------------------------
-- Sequences: nextval does not wait for other transactions and is not
-- rolled back.  ALTER SEQUENCE is transactional, and nextval waits for it.
CREATE SEQUENCE seq;
--@ session a
BEGIN;
SELECT nextval('seq');
--@ session b
--@ async
SELECT nextval('seq');
--@ await b
--@ session a
ROLLBACK;
SELECT nextval('seq'), currval('seq');
BEGIN;
ALTER SEQUENCE seq RESTART WITH 100;
SELECT nextval('seq');
--@ session b
--@ async
SELECT nextval('seq');
--@ session a
ROLLBACK;
--@ await b
--@ session main
SELECT last_value, is_called FROM seq;

-- ---------------------------------------------------------------------
-- Serializable transactions.
CREATE TABLE duty (doc text PRIMARY KEY, on_call boolean NOT NULL);
INSERT INTO duty VALUES ('alice', true), ('bob', true);
-- A read-only deferrable transaction waits until it can take a snapshot
-- that no read-write serializable transaction can invalidate.
--@ session a
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT doc, on_call FROM duty ORDER BY doc;
--@ session c
BEGIN ISOLATION LEVEL SERIALIZABLE READ ONLY DEFERRABLE;
--@ async
SELECT doc, on_call FROM duty ORDER BY doc;
--@ session main
SELECT application_name, state,
       CASE WHEN state = 'active' THEN wait_event_type END AS wait_event_type,
       CASE WHEN state = 'active' THEN wait_event END AS wait_event
FROM pg_stat_activity WHERE application_name IN ('a', 'c') ORDER BY 1;
--@ session a
UPDATE duty SET on_call = false WHERE doc = 'bob';
COMMIT;
--@ await c
--@ session c
COMMIT;

-- Predicate locks, by session.  Whether a's committed transaction above
-- has let go of its predicate locks yet depends on timing (c, woken by
-- a's commit, may clear old transactions before a has put itself on the
-- list of finished ones).  A serializable transaction that ends while no
-- other is running clears them in any case.
--@ session main
UPDATE duty SET on_call = true;
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT count(*) FROM duty;
COMMIT;
--@ session a
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT count(*) FROM duty WHERE on_call;
--@ session b
BEGIN ISOLATION LEVEL SERIALIZABLE;
SET LOCAL enable_seqscan = off;
SELECT doc, on_call FROM duty WHERE doc IN ('alice', 'bob') ORDER BY doc;
--@ session main
SELECT s.application_name, l.locktype, l.relation::regclass, l.page, l.tuple, l.mode, l.granted
FROM pg_locks l JOIN pg_stat_activity s ON s.pid = l.pid
WHERE l.mode = 'SIReadLock' ORDER BY 1, 2, 3, 4, 5;
-- A write skew found at the second write, after the first commit.
--@ session a
UPDATE duty SET on_call = false WHERE doc = 'alice';
COMMIT;
--@ session b
--@ error 40001
UPDATE duty SET on_call = false WHERE doc = 'bob';
ROLLBACK;
-- A write skew over rows that do not exist yet, found at commit.
--@ session a
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT count(*) FROM duty WHERE doc LIKE 'night%';
--@ session b
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT count(*) FROM duty WHERE doc LIKE 'night%';
INSERT INTO duty VALUES ('night-b', true);
--@ session a
INSERT INTO duty VALUES ('night-a', true);
--@ session b
COMMIT;
--@ session a
--@ error 40001
COMMIT;
--@ session main
SELECT * FROM duty ORDER BY doc;
