--@ config max_prepared_transactions = 5

-- Which row versions each transaction can see, at every stage of a row's
-- life, from concurrent transactions at each isolation level.
--
-- Sessions.  Writers: w1, w2 (and pa, pb, which prepare their transactions).
-- Observers, one per kind of snapshot:
--   rc       READ COMMITTED, in a transaction block: a new snapshot per statement
--   auto     outside any transaction block
--   rr_old   REPEATABLE READ, snapshot taken before the writers' changes
--   rr_new   REPEATABLE READ, snapshot taken after them (while still open)
--   ser_old  SERIALIZABLE, snapshot taken before the changes
--   ser_new  SERIALIZABLE, snapshot taken after them
--   ro       SERIALIZABLE READ ONLY, snapshot taken before the changes
--   rod      SERIALIZABLE READ ONLY DEFERRABLE, snapshot taken before them
-- main sets up and looks at the pages.  In the scenes about anomalies the
-- readers are ru, rc, rr and ser, named for their isolation level.

CREATE EXTENSION pageinspect;
CREATE EXTENSION pgstattuple;
CREATE EXTENSION pg_visibility;

-- The line pointers and tuple headers of one heap page, with the infomask
-- bits that say what happened to a version (hint bits left out).
CREATE FUNCTION page_of(rel text, blk int DEFAULT 0)
RETURNS TABLE (lp smallint, lp_flags smallint, xmin xid, xmax xid, field3 int,
               t_ctid tid, flags text)
LANGUAGE sql AS $$
SELECT h.lp, h.lp_flags, h.t_xmin, h.t_xmax, h.t_field3, h.t_ctid,
       (SELECT string_agg(replace(f, 'HEAP_', ''), ' ' ORDER BY f)
        FROM unnest((heap_tuple_infomask_flags(h.t_infomask, h.t_infomask2)).raw_flags) f
        WHERE f NOT IN ('HEAP_XMIN_COMMITTED', 'HEAP_XMIN_INVALID', 'HEAP_XMAX_COMMITTED',
                        'HEAP_XMAX_INVALID', 'HEAP_HASVARWIDTH', 'HEAP_HASNULL'))
FROM heap_page_items(get_raw_page(rel, blk)) h
ORDER BY h.lp
$$;

-- Every line pointer of a table's TOAST relation.
CREATE FUNCTION toast_items(rel regclass)
RETURNS TABLE (blk int, lp smallint, lp_flags smallint, lp_len smallint, xmin xid, xmax xid)
LANGUAGE sql AS $$
SELECT b, h.lp, h.lp_flags, h.lp_len, h.t_xmin, h.t_xmax
FROM (SELECT reltoastrelid::regclass::text AS t FROM pg_class WHERE oid = rel) c,
     generate_series(0, (pg_relation_size(c.t) / 8192)::int - 1) b,
     heap_page_items(get_raw_page(c.t, b)) h
ORDER BY b, h.lp
$$;

-- What each session holds: its transaction ID and the xmin of its snapshot.
CREATE VIEW act AS
SELECT application_name AS session, state, backend_xid, backend_xmin
FROM pg_stat_activity
WHERE backend_type = 'client backend' AND application_name <> 'runner'
  AND pid <> pg_backend_pid();

-- Writers' transaction IDs, kept to ask about them after they have ended.
CREATE TABLE xids (name text PRIMARY KEY, xid xid8 NOT NULL);
CREATE VIEW xact_status AS SELECT name, xid, pg_xact_status(xid) AS status FROM xids;

-- =====================================================================
-- The grid: one row per stage of a row's life, every observer reading
-- every row at each stage.  w1 will commit; w2 will roll back; pa and pb
-- prepare their transactions, then pa is committed and pb rolled back.
-- =====================================================================
CREATE TABLE life (id int PRIMARY KEY, k int NOT NULL, v text NOT NULL);
CREATE INDEX life_k ON life (k);
INSERT INTO life VALUES
    (1, 10, 'update'), (2, 20, 'update twice'), (3, 30, 'hot update'),
    (4, 40, 'update the indexed column'), (5, 50, 'delete'),
    (6, 60, 'savepoint released'), (7, 70, 'savepoint rolled back'),
    (8, 80, 'update rolled back'), (9, 90, 'delete rolled back'), (10, 100, 'untouched');
-- Rows to lock, to change by two writers in turn, and to change in
-- prepared transactions.
CREATE TABLE lk (id int PRIMARY KEY, v text NOT NULL);
INSERT INTO lk VALUES
    (1, 'for update'), (2, 'for no key update'), (3, 'for share'),
    (4, 'for key share, twice'), (5, 'two writers'), (6, 'prepared update'),
    (7, 'prepared delete, rolled back');
-- A row to move to another partition.
CREATE TABLE part (id int NOT NULL, region text NOT NULL, v text NOT NULL)
    PARTITION BY LIST (region);
CREATE TABLE part_e PARTITION OF part FOR VALUES IN ('east');
CREATE TABLE part_w PARTITION OF part FOR VALUES IN ('west');
INSERT INTO part VALUES (1, 'east', 'moves west'), (2, 'east', 'stays');
-- Two rows with a TOASTed column: one has it updated, one another column.
CREATE TABLE doc (id int PRIMARY KEY, title text NOT NULL, body text NOT NULL);
ALTER TABLE doc ALTER COLUMN body SET STORAGE EXTERNAL;
INSERT INTO doc
SELECT d, 'doc ' || d, (SELECT string_agg(md5(d || ':' || i), '') FROM generate_series(1, 76 - 5 * d) i)
FROM generate_series(1, 2) d;
CREATE VIEW seen AS
SELECT 'life' AS rel, id, v || ' (k ' || k || ')' AS v, xmin, xmax, cmin, cmax, ctid FROM life
UNION ALL
SELECT 'lk', id, v, xmin, xmax, cmin, cmax, ctid FROM lk
UNION ALL
SELECT tableoid::regclass::text, id, region || ': ' || v, xmin, xmax, cmin, cmax, ctid FROM part
UNION ALL
SELECT 'doc', id, title || ', ' || length(body) || ' bytes, md5 ' || left(md5(body), 8),
       xmin, xmax, cmin, cmax, ctid
FROM doc;
SELECT * FROM seen ORDER BY rel, id;

-- The old snapshots.  The deferrable one first: it gets a safe snapshot at
-- once only while no read-write serializable transaction is running.
--@ session rod
BEGIN ISOLATION LEVEL SERIALIZABLE READ ONLY DEFERRABLE;
SELECT pg_current_snapshot();
--@ session rr_old
BEGIN ISOLATION LEVEL REPEATABLE READ;
SELECT pg_current_snapshot();
--@ session ser_old
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT pg_current_snapshot();
--@ session ro
BEGIN ISOLATION LEVEL SERIALIZABLE READ ONLY;
SELECT pg_current_snapshot();
--@ session rc
BEGIN;

-- The first of two writers changes lk 5 and commits.
--@ session w2
UPDATE lk SET v = 'two writers: the first, committed' WHERE id = 5;

--@ session w1
BEGIN;
INSERT INTO life VALUES (11, 110, 'inserted');
UPDATE life SET v = 'updated' WHERE id = 1;
UPDATE life SET v = 'updated once' WHERE id = 2;
UPDATE life SET v = 'updated twice' WHERE id = 2;
UPDATE life SET v = 'hot updated' WHERE id = 3;
UPDATE life SET k = 41 WHERE id = 4;
DELETE FROM life WHERE id = 5;
SAVEPOINT a;
UPDATE life SET v = 'changed in a released savepoint' WHERE id = 6;
INSERT INTO life VALUES (12, 120, 'inserted in a released savepoint');
RELEASE a;
SAVEPOINT b;
UPDATE life SET v = 'changed in a rolled back savepoint' WHERE id = 7;
INSERT INTO life VALUES (13, 130, 'inserted in a rolled back savepoint');
ROLLBACK TO b;
RELEASE b;
COPY life FROM STDIN;
14	140	copied
15	150	copied
\.
-- INSERT ... SELECT reads the table as it was before the statement began:
-- the two copied rows are copied once each, not again and again.
WITH i AS (
    INSERT INTO life SELECT id + 100, k + 1000, v || ' again' FROM life WHERE id >= 14
    RETURNING id, v, cmin
)
SELECT * FROM i ORDER BY id;
-- The second writer of lk 5; row locks of each strength; a partition
-- move; a new TOAST value, and an update that keeps the old one.
UPDATE lk SET v = 'two writers: the second' WHERE id = 5;
SELECT id FROM lk WHERE id = 1 FOR UPDATE;
SELECT id FROM lk WHERE id = 2 FOR NO KEY UPDATE;
SELECT id FROM lk WHERE id = 3 FOR SHARE;
SELECT id FROM lk WHERE id = 4 FOR KEY SHARE;
UPDATE part SET region = 'west' WHERE id = 1;
UPDATE doc SET body = body || 'x' WHERE id = 1;
UPDATE doc SET title = 'doc 2, retitled' WHERE id = 2;
-- The writer sees all its own changes, each version with its command ID.
SELECT * FROM seen ORDER BY rel, id;

--@ session w2
BEGIN;
INSERT INTO life VALUES (20, 200, 'inserted, to be rolled back');
UPDATE life SET v = 'updated, to be rolled back' WHERE id = 8;
DELETE FROM life WHERE id = 9;
SELECT id FROM lk WHERE id = 4 FOR KEY SHARE;
SELECT * FROM seen ORDER BY rel, id;

--@ session pa
BEGIN;
UPDATE lk SET v = 'prepared update, committed' WHERE id = 6;
INSERT INTO lk VALUES (8, 'prepared insert, committed');
PREPARE TRANSACTION 'pa';
--@ session pb
BEGIN;
DELETE FROM lk WHERE id = 7;
INSERT INTO lk VALUES (9, 'prepared insert, rolled back');
PREPARE TRANSACTION 'pb';

--@ session main
INSERT INTO xids
SELECT application_name, backend_xid::text::xid8
FROM pg_stat_activity WHERE application_name IN ('w1', 'w2')
UNION ALL
SELECT gid, transaction::text::xid8 FROM pg_prepared_xacts;
SELECT gid, transaction, owner, database FROM pg_prepared_xacts ORDER BY gid;
-- Every version on the page: old and new ones of each update, the HOT
-- chain of row 3 and the plain update of row 4, the subtransactions' xmins.
SELECT * FROM page_of('life');
-- Locked rows carry the locker in xmax, with lock-only bits; two key-share
-- lockers make a multixact.
SELECT * FROM page_of('lk');
SELECT m.xid, m.mode FROM lk, pg_get_multixact_members(lk.xmax) m WHERE lk.id = 4 ORDER BY m.xid::text;
-- The moved row's old version points nowhere: it went to another partition.
SELECT * FROM page_of('part_e');
-- The new body has chunks of its own; the retitled row shares the old ones.
SELECT * FROM toast_items('doc');

-- Stage: changed, locked, prepared; nothing committed since the old
-- snapshots but w2's first change of lk 5.  The new snapshots are taken now.
--@ session rr_new
BEGIN ISOLATION LEVEL REPEATABLE READ;
SELECT * FROM seen ORDER BY rel, id;
--@ session ser_new
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT * FROM seen ORDER BY rel, id;
-- READ COMMITTED: none of w1, w2, pa, pb; old versions with their xmax
-- set; locked rows with the locker in xmax; lk 5 as the first writer left it.
--@ session rc
SELECT * FROM seen ORDER BY rel, id;
--@ session auto
SELECT * FROM seen ORDER BY rel, id;
-- The old snapshots: the same, but lk 5 as it was before either writer.
--@ session rr_old
SELECT * FROM seen ORDER BY rel, id;
--@ session ser_old
SELECT * FROM seen ORDER BY rel, id;
--@ session ro
SELECT * FROM seen ORDER BY rel, id;
--@ session rod
SELECT * FROM seen ORDER BY rel, id;
--@ session main
SELECT * FROM act ORDER BY session;
SELECT * FROM xact_status ORDER BY name;

--@ session w1
COMMIT;
--@ session w2
ROLLBACK;
--@ session main
COMMIT PREPARED 'pa';
ROLLBACK PREPARED 'pb';
SELECT * FROM xact_status ORDER BY name;

-- Stage: w1 and pa committed, w2 and pb rolled back.
-- READ COMMITTED and autocommit see the committed work and nothing of the
-- rest.  Lock-only xmax of committed lockers stays; the rows stay visible.
--@ session rc
SELECT * FROM seen ORDER BY rel, id;
--@ session auto
SELECT * FROM seen ORDER BY rel, id;
-- Snapshots taken before the changes still see the old versions.
--@ session rr_old
SELECT * FROM seen ORDER BY rel, id;
--@ session ser_old
SELECT * FROM seen ORDER BY rel, id;
--@ session ro
SELECT * FROM seen ORDER BY rel, id;
--@ session rod
SELECT * FROM seen ORDER BY rel, id;
-- Snapshots taken while w1 and pa were running: they are in the xip list
-- for good, and stay invisible.
--@ session rr_new
SELECT * FROM seen ORDER BY rel, id;
--@ session ser_new
SELECT * FROM seen ORDER BY rel, id;
-- Commit and rollback leave the tuples as they were; only the commit log
-- (and, later, hint bits) know.
--@ session main
SELECT * FROM page_of('life');

-- The old snapshots may read the old versions but not change them.
--@ session rr_old
--@ error 40001
UPDATE part SET v = 'changed by rr_old' WHERE id = 1;
ROLLBACK;
--@ session ser_old
--@ error 40001
DELETE FROM lk WHERE id = 5;
ROLLBACK;
-- A row only locked since the snapshot may be changed.
--@ session rr_new
UPDATE lk SET v = 'for update, then updated' WHERE id = 1 RETURNING id, v, xmin, xmax;
COMMIT;
--@ session ser_new
COMMIT;
--@ session ro
COMMIT;
--@ session rod
COMMIT;
--@ session rc
COMMIT;

-- =====================================================================
-- Inside one transaction: command IDs.
-- =====================================================================
CREATE TABLE cid (id int PRIMARY KEY, v text NOT NULL);
--@ session w1
BEGIN;
INSERT INTO cid VALUES (1, 'a'), (2, 'b');
-- Each statement sees the rows of the statements before it, not its own.
INSERT INTO cid SELECT id + 10, v || '+' FROM cid;
INSERT INTO cid SELECT id + 100, v || '*' FROM cid;
SELECT id, v, xmin, cmin, cmax, xmax FROM cid ORDER BY id;
-- A cursor reads with the command ID it was declared at.
DECLARE early CURSOR FOR SELECT id, v, cmin FROM cid ORDER BY id;
FETCH 2 FROM early;
-- An UPDATE meets each row once, never the versions it made itself.
WITH u AS (UPDATE cid SET id = id + 1000 RETURNING id, v, cmin, cmax)
SELECT * FROM u ORDER BY id;
DELETE FROM cid WHERE id > 1100;
-- The cursor goes on with the rows as they were when it was declared.
FETCH ALL FROM early;
SELECT id, v, cmin, cmax FROM cid ORDER BY id;
-- A data-modifying CTE: the main query sees the table as it was before the
-- whole statement, without the CTE's changes.
WITH ins AS (INSERT INTO cid VALUES (5000, 'from a cte') RETURNING id),
     del AS (DELETE FROM cid WHERE id = 1001 RETURNING id)
SELECT (SELECT count(*) FROM cid) AS main_sees,
       (SELECT array_agg(id ORDER BY id) FROM cid WHERE id IN (1001, 5000)) AS of_these,
       (SELECT id FROM ins) AS inserted, (SELECT id FROM del) AS deleted;
SELECT id FROM cid WHERE id IN (1001, 5000) ORDER BY id;
-- Two changes of one row in one statement: only one takes effect.  The
-- unreferenced CTE runs to completion after the main query, finds the row
-- already changed by the same command, and leaves it.
WITH a AS (UPDATE cid SET v = 'from the cte' WHERE id = 1002 RETURNING v)
UPDATE cid SET v = 'from the main query' WHERE id = 1002 RETURNING v;
SELECT id, v, cmin FROM cid WHERE id = 1002;
COMMIT;

-- A WITH HOLD cursor keeps its rows after the commit, whatever happens next.
--@ session w1
BEGIN;
DECLARE held CURSOR WITH HOLD FOR SELECT id, v FROM cid ORDER BY id;
FETCH 1 FROM held;
UPDATE cid SET v = 'changed after the declare';
COMMIT;
--@ session w2
DELETE FROM cid WHERE id < 2000;
--@ session w1
FETCH ALL FROM held;

-- Triggers and functions called in the middle of a statement.
--@ session main
CREATE TABLE trg (id int PRIMARY KEY, before_saw bigint, note text);
CREATE TABLE trg_log (id int PRIMARY KEY, after_saw bigint);
CREATE FUNCTION trg_before() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.before_saw := (SELECT count(*) FROM trg);
    RETURN NEW;
END $$;
CREATE FUNCTION trg_after() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO trg_log VALUES (NEW.id, (SELECT count(*) FROM trg));
    RETURN NULL;
END $$;
CREATE TRIGGER b BEFORE INSERT ON trg FOR EACH ROW EXECUTE FUNCTION trg_before();
CREATE TRIGGER a AFTER INSERT ON trg FOR EACH ROW EXECUTE FUNCTION trg_after();
CREATE FUNCTION noted_volatile() RETURNS bigint LANGUAGE sql VOLATILE
    AS $$ SELECT count(*) FROM trg WHERE note IS NOT NULL $$;
CREATE FUNCTION noted_stable() RETURNS bigint LANGUAGE sql STABLE
    AS $$ SELECT count(*) FROM trg WHERE note IS NOT NULL $$;
--@ session w1
BEGIN ISOLATION LEVEL REPEATABLE READ;
-- A BEFORE ROW trigger sees the rows the statement inserted before this
-- one; an AFTER ROW trigger runs when the statement is done and sees all.
INSERT INTO trg (id) SELECT g FROM generate_series(1, 3) g;
SELECT t.id, t.before_saw, l.after_saw FROM trg t JOIN trg_log l USING (id) ORDER BY t.id;
-- A volatile function takes a new command ID and sees the rows updated so
-- far; a stable one reads with the statement's own snapshot.
WITH u AS (
    UPDATE trg SET note = 'noted' RETURNING id, noted_volatile() AS volatile_saw,
                                            noted_stable() AS stable_saw
)
SELECT * FROM u ORDER BY id;
COMMIT;

-- =====================================================================
-- Snapshot mechanics.
-- =====================================================================
--@ session main
CREATE TABLE snap (id int PRIMARY KEY, v int NOT NULL);
INSERT INTO snap VALUES (1, 0), (2, 0);

-- A transaction gets an ID only when it first writes or locks a row.
--@ session w1
BEGIN;
SELECT txid_current_if_assigned(), pg_current_xact_id_if_assigned();
SELECT id FROM snap WHERE id = 2 FOR KEY SHARE;
SELECT txid_current_if_assigned() = pg_current_xact_id()::text::bigint AS same,
       pg_current_xact_id_if_assigned();

-- REPEATABLE READ: BEGIN takes no snapshot, nor do SET, SHOW, SAVEPOINT
-- and LOCK; the first query does.
--@ session rr_old
BEGIN ISOLATION LEVEL REPEATABLE READ;
SET LOCAL work_mem = '2MB';
SHOW transaction_isolation;
SAVEPOINT s;
LOCK TABLE snap IN ACCESS SHARE MODE;
RELEASE s;
--@ session main
SELECT * FROM act WHERE session IN ('w1', 'rr_old') ORDER BY session;
--@ session w2
WITH u AS (UPDATE snap SET v = v + 1 WHERE id = 1 RETURNING v)
INSERT INTO xids SELECT 'snap w2 first', pg_current_xact_id() FROM u;
--@ session rr_old
SELECT id, v, xmin FROM snap ORDER BY id;
-- SERIALIZABLE: a query that reads no table takes the snapshot too.
--@ session ser_old
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT 1;
--@ session w2
WITH u AS (UPDATE snap SET v = v + 1 WHERE id = 1 RETURNING v)
INSERT INTO xids SELECT 'snap w2 second', pg_current_xact_id() FROM u;
--@ session rr_old
SELECT id, v, xmin FROM snap ORDER BY id;
SELECT * FROM xids WHERE name LIKE 'snap %' ORDER BY name;
--@ session ser_old
SELECT id, v, xmin FROM snap ORDER BY id;
-- The snapshot itself: xmin, xmax and the transactions in progress.
--@ session rr_old
SELECT pg_current_snapshot(), pg_snapshot_xmin(pg_current_snapshot()),
       pg_snapshot_xmax(pg_current_snapshot()),
       ARRAY(SELECT pg_snapshot_xip(pg_current_snapshot()) ORDER BY 1) AS xip;
-- Every transaction from just below xmin up to xmax, as this snapshot sees it.
SELECT x, pg_xact_status(x), pg_visible_in_snapshot(x, s)
FROM (SELECT pg_current_snapshot() AS s) q,
     LATERAL (SELECT g::text::xid8 AS x
              FROM generate_series(pg_snapshot_xmin(q.s)::text::bigint - 1,
                                   pg_snapshot_xmax(q.s)::text::bigint) g) r
ORDER BY x;
-- A READ COMMITTED statement's fresh snapshot, for comparison.
--@ session rc
SELECT pg_current_snapshot();
SELECT x, pg_xact_status(x), pg_visible_in_snapshot(x, s)
FROM (SELECT pg_current_snapshot() AS s) q,
     LATERAL (SELECT g::text::xid8 AS x
              FROM generate_series(pg_snapshot_xmin(q.s)::text::bigint - 1,
                                   pg_snapshot_xmax(q.s)::text::bigint - 1) g) r
ORDER BY x;
--@ session main
SELECT * FROM act WHERE session IN ('w1', 'w2', 'rr_old', 'ser_old', 'rc') ORDER BY session;
SELECT * FROM xact_status WHERE name LIKE 'snap %' ORDER BY name;

-- Exporting a snapshot and importing it elsewhere.  The identifier is the
-- exporter's process slot and local transaction number, the same on every
-- run; it must be written out below, so it changes when the sessions or
-- transactions before this point change.
--@ session rr_old
SELECT pg_export_snapshot();
--@ session main
SELECT pg_ls_dir('pg_snapshots') ORDER BY 1;
--@ session w2
UPDATE snap SET v = v + 1 WHERE id = 1;
--@ session rr_new
BEGIN ISOLATION LEVEL REPEATABLE READ;
SET TRANSACTION SNAPSHOT '00000002-00000003-1';
SELECT id, v, xmin FROM snap ORDER BY id;
SELECT pg_current_snapshot();
COMMIT;
-- Misused: into SERIALIZABLE from REPEATABLE READ, after a query, at READ
-- COMMITTED, with a malformed or unknown identifier, outside a block.
--@ session ser_new
BEGIN ISOLATION LEVEL SERIALIZABLE;
--@ error 0A000
SET TRANSACTION SNAPSHOT '00000002-00000003-1';
ROLLBACK;
BEGIN ISOLATION LEVEL REPEATABLE READ;
SELECT 1;
--@ error 25001
SET TRANSACTION SNAPSHOT '00000002-00000003-1';
ROLLBACK;
BEGIN;
--@ error 0A000
SET TRANSACTION SNAPSHOT '00000002-00000003-1';
ROLLBACK;
BEGIN ISOLATION LEVEL REPEATABLE READ;
--@ error 22023
SET TRANSACTION SNAPSHOT 'not a snapshot';
ROLLBACK;
BEGIN ISOLATION LEVEL REPEATABLE READ;
--@ error 42704
SET TRANSACTION SNAPSHOT '0000000F-0000FFFF-1';
ROLLBACK;
--@ error 0A000
SET TRANSACTION SNAPSHOT '00000002-00000003-1';
-- Not from a subtransaction; and gone when the exporter ends.
--@ session rr_old
SAVEPOINT s2;
--@ error 25001
SELECT pg_export_snapshot();
ROLLBACK TO s2;
COMMIT;
--@ session rr_new
BEGIN ISOLATION LEVEL REPEATABLE READ;
--@ error 42704
SET TRANSACTION SNAPSHOT '00000002-00000003-1';
ROLLBACK;
-- A read-only serializable snapshot goes only to another read-only one.
--@ session ro
BEGIN ISOLATION LEVEL SERIALIZABLE READ ONLY;
SELECT pg_export_snapshot();
--@ session ser_new
BEGIN ISOLATION LEVEL SERIALIZABLE;
--@ error 0A000
SET TRANSACTION SNAPSHOT '00000004-00000003-1';
ROLLBACK;
BEGIN ISOLATION LEVEL SERIALIZABLE READ ONLY;
SET TRANSACTION SNAPSHOT '00000004-00000003-1';
SELECT id, v, xmin FROM snap ORDER BY id;
COMMIT;
--@ session ro
COMMIT;
--@ session ser_old
COMMIT;
--@ session w1
COMMIT;

-- =====================================================================
-- What the indexes say: every path must agree with the sequential scan.
-- =====================================================================
--@ session main
CREATE TABLE ix (id int PRIMARY KEY, k int NOT NULL, v text NOT NULL);
INSERT INTO ix SELECT g, g % 50, 'v' || g FROM generate_series(1, 400) g;
CREATE INDEX ix_k ON ix (k) INCLUDE (id);
VACUUM (ANALYZE) ix;
CREATE FUNCTION via_seq(kk int) RETURNS text LANGUAGE sql STABLE
    SET enable_indexscan = off SET enable_indexonlyscan = off SET enable_bitmapscan = off
    RETURN (SELECT string_agg(id::text, ',' ORDER BY id) FROM ix WHERE k = kk);
CREATE FUNCTION via_index(kk int) RETURNS text LANGUAGE sql STABLE
    SET enable_seqscan = off SET enable_indexonlyscan = off SET enable_bitmapscan = off
    RETURN (SELECT string_agg(id::text, ',' ORDER BY id) FROM ix WHERE k = kk);
CREATE FUNCTION via_ionly(kk int) RETURNS text LANGUAGE sql STABLE
    SET enable_seqscan = off SET enable_bitmapscan = off
    RETURN (SELECT string_agg(id::text, ',' ORDER BY id) FROM ix WHERE k = kk);
CREATE FUNCTION via_bitmap(kk int) RETURNS text LANGUAGE sql STABLE
    SET enable_seqscan = off SET enable_indexscan = off
    RETURN (SELECT string_agg(id::text, ',' ORDER BY id) FROM ix WHERE k = kk);
-- The plans those settings give, executed, with heap fetches counted.
CREATE FUNCTION plan_via(path text, kk int) RETURNS SETOF text LANGUAGE plpgsql AS $$
BEGIN
    PERFORM set_config('enable_seqscan', (path = 'seq')::text, true);
    PERFORM set_config('enable_indexscan', (path IN ('index', 'ionly'))::text, true);
    PERFORM set_config('enable_indexonlyscan', (path = 'ionly')::text, true);
    PERFORM set_config('enable_bitmapscan', (path = 'bitmap')::text, true);
    RETURN QUERY EXECUTE format(
        'EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF) SELECT id FROM ix WHERE k = %s',
        kk);
END $$;
CREATE VIEW paths AS
SELECT via_seq(7) AS seq, via_index(7) AS index, via_ionly(7) AS ionly, via_bitmap(7) AS bitmap,
       via_seq(7) = ALL (ARRAY[via_index(7), via_ionly(7), via_bitmap(7)]) AS agree;
SELECT p, line FROM unnest(ARRAY['seq', 'index', 'ionly', 'bitmap']) WITH ORDINALITY AS u(p, n),
     LATERAL plan_via(p, 7) WITH ORDINALITY AS e(line, m)
ORDER BY n, m;
SELECT blkno, all_visible, all_frozen FROM pg_visibility_map('ix') ORDER BY blkno;

--@ session rod
BEGIN ISOLATION LEVEL SERIALIZABLE READ ONLY DEFERRABLE;
SELECT * FROM paths;
--@ session rr_old
BEGIN ISOLATION LEVEL REPEATABLE READ;
SELECT * FROM paths;
--@ session ser_old
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT * FROM paths;
--@ session ro
BEGIN ISOLATION LEVEL SERIALIZABLE READ ONLY;
SELECT * FROM paths;
--@ session rc
BEGIN;

-- w1 moves row 8 into k = 7 (a new index entry), deletes 57, inserts 401.
--@ session w1
BEGIN;
UPDATE ix SET k = 7 WHERE id = 8;
DELETE FROM ix WHERE id = 57;
INSERT INTO ix VALUES (401, 7, 'new');
SELECT * FROM paths;
-- The changes cleared the all-visible bits of two pages: the index-only
-- scan has to visit the heap there.
--@ session main
SELECT blkno, all_visible, all_frozen FROM pg_visibility_map('ix') ORDER BY blkno;
SELECT line FROM plan_via('ionly', 7) WITH ORDINALITY AS e(line, m) ORDER BY m;

-- Stage: not committed.  Every path gives the old set, also where the
-- index already holds entries for the new versions.  (The old snapshots
-- read again below, after the commit.)
--@ session rr_new
BEGIN ISOLATION LEVEL REPEATABLE READ;
SELECT * FROM paths;
--@ session ser_new
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT * FROM paths;
--@ session rc
SELECT * FROM paths;
--@ session auto
SELECT * FROM paths;

--@ session w1
COMMIT;
-- Stage: committed.  New statements see the new set, old snapshots the old.
--@ session rc
SELECT * FROM paths;
--@ session auto
SELECT * FROM paths;
--@ session rr_old
SELECT * FROM paths;
--@ session ser_old
SELECT * FROM paths;
--@ session ro
SELECT * FROM paths;
--@ session rod
SELECT * FROM paths;
--@ session rr_new
SELECT * FROM paths;
--@ session ser_new
SELECT * FROM paths;
-- VACUUM can neither remove the dead versions nor set the bits again while
-- the old snapshots are open.
--@ session main
VACUUM ix;
SELECT blkno, all_visible, all_frozen FROM pg_visibility_map('ix') ORDER BY blkno;
SELECT tuple_count, dead_tuple_count FROM pgstattuple('ix');
--@ session rr_old
SELECT * FROM paths;
COMMIT;
--@ session ser_old
COMMIT;
--@ session ro
COMMIT;
--@ session rod
COMMIT;
--@ session rr_new
COMMIT;
--@ session ser_new
COMMIT;
--@ session rc
COMMIT;
-- With them gone it can: the index-only scan needs the heap no more.
--@ session main
VACUUM ix;
SELECT blkno, all_visible, all_frozen FROM pg_visibility_map('ix') ORDER BY blkno;
SELECT tuple_count, dead_tuple_count FROM pgstattuple('ix');
SELECT line FROM plan_via('ionly', 7) WITH ORDINALITY AS e(line, m) ORDER BY m;
--@ session auto
SELECT * FROM paths;

-- =====================================================================
-- What old snapshots hold back: VACUUM and pruning on access.
-- =====================================================================
--@ session main
CREATE TABLE gc (id int PRIMARY KEY, v int NOT NULL);
INSERT INTO gc SELECT g, g FROM generate_series(1, 4) g;
--@ session rr_old
BEGIN ISOLATION LEVEL REPEATABLE READ;
SELECT id, v, xmin, xmax FROM gc ORDER BY id;
-- A READ COMMITTED transaction between statements holds no snapshot.
--@ session rc
BEGIN;
SELECT id, v FROM gc ORDER BY id;
--@ session w1
UPDATE gc SET v = v * 10 WHERE id <= 2;
DELETE FROM gc WHERE id = 3;
--@ session main
SELECT * FROM act WHERE session IN ('rr_old', 'rc') ORDER BY session;
VACUUM gc;
SELECT * FROM page_of('gc');
SELECT tuple_count, dead_tuple_count FROM pgstattuple('gc');
--@ session rr_old
SELECT id, v, xmin, xmax FROM gc ORDER BY id;
COMMIT;
--@ session main
VACUUM gc;
SELECT * FROM page_of('gc');
SELECT tuple_count, dead_tuple_count FROM pgstattuple('gc');
--@ session rc
SELECT id, v, xmin, xmax FROM gc ORDER BY id;
COMMIT;

-- Pruning on access: a nearly full page with a HOT update on it is pruned
-- by whoever reads it next, but only once no snapshot needs the old version.
--@ session main
CREATE TABLE pr (id int PRIMARY KEY, pad text NOT NULL);
INSERT INTO pr SELECT g, repeat(chr(96 + g % 26), 200) FROM generate_series(1, 33) g;
SELECT lower, upper, prune_xid FROM page_header(get_raw_page('pr', 0));
--@ session rr_old
BEGIN ISOLATION LEVEL REPEATABLE READ;
SELECT count(*) FROM pr;
--@ session w1
UPDATE pr SET pad = upper(pad) WHERE id = 1;
--@ session main
SELECT lower, upper, prune_xid FROM page_header(get_raw_page('pr', 0));
SELECT sum(length(pad)) FROM pr;
SELECT * FROM page_of('pr') WHERE lp IN (1, 34) ORDER BY lp;
--@ session rr_old
SELECT id, left(pad, 3), xmin, xmax FROM pr WHERE id = 1;
COMMIT;
-- (Read by another session: main would go on trusting the horizon it last
-- computed, since no transaction ID has been assigned since.)
--@ session auto
SELECT sum(length(pad)) FROM pr;
--@ session main
SELECT * FROM page_of('pr') WHERE lp IN (1, 34) ORDER BY lp;
SELECT lower, upper, prune_xid FROM page_header(get_raw_page('pr', 0));

-- =====================================================================
-- System catalogs follow the same rules, except where a lookup takes a
-- fresh catalog snapshot whatever the isolation level.
-- =====================================================================
--@ session main
CREATE TABLE cat (id int PRIMARY KEY, v text NOT NULL);
INSERT INTO cat VALUES (1, 'one'), (2, 'two');
CREATE TABLE cat2 (id int NOT NULL);
INSERT INTO cat2 VALUES (1), (2);
--@ session rr_old
BEGIN ISOLATION LEVEL REPEATABLE READ;
SELECT count(*) FROM pg_class WHERE relname = 'fresh';
--@ session ser_old
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT count(*) FROM pg_class WHERE relname = 'fresh';
--@ session w1
BEGIN;
CREATE TABLE fresh (id int, v text);
INSERT INTO fresh VALUES (1, 'new');
ALTER TABLE cat ADD COLUMN extra int NOT NULL DEFAULT 7;
SELECT relname, xmin = pg_current_xact_id()::xid AS mine FROM pg_class
WHERE relname IN ('fresh', 'cat') ORDER BY relname;
-- DDL that is not committed: no one else sees the catalog rows.
--@ session rc
SELECT relname FROM pg_class WHERE relname IN ('fresh', 'cat') ORDER BY relname;
SELECT attname FROM pg_attribute WHERE attrelid = 'cat'::regclass AND attnum > 0 ORDER BY attnum;
SELECT to_regclass('fresh');
--@ session auto
--@ error 42P01
SELECT * FROM fresh;
--@ session w1
COMMIT;
--@ session rc
SELECT relname FROM pg_class WHERE relname IN ('fresh', 'cat') ORDER BY relname;
SELECT * FROM cat ORDER BY id;
-- The old snapshot reads pg_class and pg_attribute as they were...
--@ session rr_old
SELECT relname FROM pg_class WHERE relname IN ('fresh', 'cat') ORDER BY relname;
SELECT attname FROM pg_attribute WHERE attrelid = 'cat'::regclass AND attnum > 0 ORDER BY attnum;
-- ...but names resolve, and table descriptions are read, with a fresh one:
-- the new table is found (and its rows are not visible), the new column is there.
SELECT to_regclass('fresh') IS NOT NULL AS resolves, pg_relation_size('fresh') > 0 AS has_data;
SELECT * FROM fresh;
SELECT * FROM cat ORDER BY id;
--@ session ser_old
SELECT * FROM fresh;
SELECT * FROM cat ORDER BY id;
-- TRUNCATE is not MVCC-safe: an old snapshot finds the table empty.
--@ session w2
TRUNCATE cat2;
INSERT INTO cat2 VALUES (3);
--@ session rr_old
SELECT * FROM cat2 ORDER BY id;
COMMIT;
--@ session ser_old
SELECT * FROM cat2 ORDER BY id;
COMMIT;

-- =====================================================================
-- The anomalies by name, at each level.
-- =====================================================================
--@ session main
CREATE TABLE acct (id int PRIMARY KEY, bal int NOT NULL);
INSERT INTO acct VALUES (1, 100), (2, 100), (3, 100);
--@ session ru
SET default_transaction_isolation = 'read uncommitted';
--@ session rr
SET default_transaction_isolation = 'repeatable read';
--@ session ser
SET default_transaction_isolation = 'serializable';

-- Dirty read: never, not even at READ UNCOMMITTED.
--@ session w1
BEGIN;
UPDATE acct SET bal = 0 WHERE id = 1;
--@ session ru
SELECT id, bal FROM acct ORDER BY id;
--@ session rc
SELECT id, bal FROM acct ORDER BY id;
--@ session rr
SELECT id, bal FROM acct ORDER BY id;
--@ session ser
SELECT id, bal FROM acct ORDER BY id;
--@ session w1
ROLLBACK;

-- Non-repeatable read and phantom read: at READ UNCOMMITTED and READ
-- COMMITTED both; at REPEATABLE READ and SERIALIZABLE neither.
--@ session ru
BEGIN;
SELECT (SELECT bal FROM acct WHERE id = 1) AS bal_1, (SELECT count(*) FROM acct WHERE bal >= 100) AS rich;
--@ session rc
BEGIN;
SELECT (SELECT bal FROM acct WHERE id = 1) AS bal_1, (SELECT count(*) FROM acct WHERE bal >= 100) AS rich;
--@ session rr
BEGIN;
SELECT (SELECT bal FROM acct WHERE id = 1) AS bal_1, (SELECT count(*) FROM acct WHERE bal >= 100) AS rich;
--@ session ser
BEGIN;
SELECT (SELECT bal FROM acct WHERE id = 1) AS bal_1, (SELECT count(*) FROM acct WHERE bal >= 100) AS rich;
--@ session w1
UPDATE acct SET bal = 150 WHERE id = 1;
INSERT INTO acct VALUES (4, 400);
--@ session ru
SELECT (SELECT bal FROM acct WHERE id = 1) AS bal_1, (SELECT count(*) FROM acct WHERE bal >= 100) AS rich;
COMMIT;
--@ session rc
SELECT (SELECT bal FROM acct WHERE id = 1) AS bal_1, (SELECT count(*) FROM acct WHERE bal >= 100) AS rich;
COMMIT;
--@ session rr
SELECT (SELECT bal FROM acct WHERE id = 1) AS bal_1, (SELECT count(*) FROM acct WHERE bal >= 100) AS rich;
COMMIT;
--@ session ser
SELECT (SELECT bal FROM acct WHERE id = 1) AS bal_1, (SELECT count(*) FROM acct WHERE bal >= 100) AS rich;
COMMIT;

-- Lost update at READ COMMITTED: read, then write a value computed by the
-- client.  The second writer waits, then overwrites: w1's +10 is lost.
--@ session rc
BEGIN;
SELECT bal FROM acct WHERE id = 2;
--@ session w1
BEGIN;
SELECT bal FROM acct WHERE id = 2;
UPDATE acct SET bal = 110 WHERE id = 2;
--@ session rc
--@ async
UPDATE acct SET bal = 120 WHERE id = 2 RETURNING bal;
--@ session w1
COMMIT;
--@ await rc
--@ session rc
COMMIT;
SELECT bal FROM acct WHERE id = 2;
-- REPEATABLE READ: the second writer is refused, the other one having committed.
--@ session rr
BEGIN;
SELECT bal FROM acct WHERE id = 2;
--@ session w1
UPDATE acct SET bal = bal + 10 WHERE id = 2;
--@ session rr
--@ error 40001
UPDATE acct SET bal = bal + 20 WHERE id = 2;
ROLLBACK;
-- SERIALIZABLE: refused after waiting for the other one to commit.
--@ session ser
BEGIN;
SELECT bal FROM acct WHERE id = 2;
--@ session w1
BEGIN;
UPDATE acct SET bal = bal + 10 WHERE id = 2;
--@ session ser
--@ error 40001
--@ async
UPDATE acct SET bal = bal + 20 WHERE id = 2;
--@ session w1
COMMIT;
--@ await ser
--@ session ser
ROLLBACK;
-- A row only locked by a committed transaction may still be changed; a
-- deleted one may not, and neither may an updated one be locked.
--@ session rr
BEGIN;
SELECT id, bal FROM acct ORDER BY id;
--@ session w1
SELECT id FROM acct WHERE id = 3 FOR UPDATE;
DELETE FROM acct WHERE id = 4;
UPDATE acct SET bal = bal - 1 WHERE id = 1;
--@ session rr
UPDATE acct SET bal = bal + 1 WHERE id = 3 RETURNING bal;
--@ error 40001
DELETE FROM acct WHERE id = 4;
ROLLBACK;
--@ session ser
BEGIN;
SELECT bal FROM acct WHERE id = 1;
--@ session w1
UPDATE acct SET bal = bal - 1 WHERE id = 1;
--@ session ser
--@ error 40001
SELECT bal FROM acct WHERE id = 1 FOR SHARE;
ROLLBACK;
-- An ON CONFLICT that meets a row its snapshot cannot see.
--@ session rr
BEGIN;
SELECT count(*) FROM acct;
--@ session w1
INSERT INTO acct VALUES (5, 500);
--@ session rr
--@ error 40001
INSERT INTO acct VALUES (5, 1) ON CONFLICT (id) DO NOTHING;
ROLLBACK;
-- At READ COMMITTED, a writer that waited for a row moved to another
-- partition cannot follow it.
--@ session w1
BEGIN;
UPDATE part SET region = 'west' WHERE id = 2;
--@ session rc
--@ error 40001
--@ async
UPDATE part SET v = 'changed by rc' WHERE id = 2;
--@ session w1
COMMIT;
--@ await rc
--@ session main
SELECT * FROM acct ORDER BY id;
SELECT tableoid::regclass, * FROM part ORDER BY id;

-- Read skew: a transfer between x and y lands between two reads.
--@ session main
CREATE TABLE pair (id text PRIMARY KEY, bal int NOT NULL);
INSERT INTO pair VALUES ('x', 50), ('y', 50);
--@ session rc
BEGIN;
SELECT bal AS x FROM pair WHERE id = 'x';
--@ session rr
BEGIN;
SELECT bal AS x FROM pair WHERE id = 'x';
--@ session ser
BEGIN;
SELECT bal AS x FROM pair WHERE id = 'x';
--@ session w1
UPDATE pair SET bal = bal + CASE id WHEN 'x' THEN -30 ELSE 30 END;
-- READ COMMITTED sees x before and y after: 50 + 80.
--@ session rc
SELECT bal AS y FROM pair WHERE id = 'y';
COMMIT;
--@ session rr
SELECT bal AS y FROM pair WHERE id = 'y';
COMMIT;
--@ session ser
SELECT bal AS y FROM pair WHERE id = 'y';
COMMIT;

-- Write skew: each checks that x + y covers its withdrawal of 90 and
-- withdraws from a different row.  REPEATABLE READ lets both commit.
--@ session main
UPDATE pair SET bal = 50;
--@ session rr
BEGIN;
SELECT sum(bal) FROM pair;
--@ session w2
BEGIN ISOLATION LEVEL REPEATABLE READ;
SELECT sum(bal) FROM pair;
--@ session rr
UPDATE pair SET bal = bal - 90 WHERE id = 'x';
--@ session w2
UPDATE pair SET bal = bal - 90 WHERE id = 'y';
--@ session rr
COMMIT;
--@ session w2
COMMIT;
--@ session main
SELECT id, bal FROM pair ORDER BY id;
UPDATE pair SET bal = 50;
-- SERIALIZABLE, the second write after the first commit: refused at the
-- write.  (With both writes before either commit, the second COMMIT is
-- refused instead; isolation.sql shows that one.)
--@ session ser
BEGIN;
SELECT sum(bal) FROM pair;
--@ session w2
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT sum(bal) FROM pair;
--@ session ser
UPDATE pair SET bal = bal - 90 WHERE id = 'x';
COMMIT;
--@ session w2
--@ error 40001
UPDATE pair SET bal = bal - 90 WHERE id = 'y';
ROLLBACK;
--@ session main
SELECT id, bal FROM pair ORDER BY id;

-- The read-only anomaly: a read-only transaction that sees a deposit but
-- not the penalty decided before it makes the penalty unserializable.
--@ session main
CREATE TABLE bank (id text PRIMARY KEY, bal int NOT NULL);
INSERT INTO bank VALUES ('X', 0), ('Y', 0);
--@ session w2
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT id, bal FROM bank ORDER BY id;
--@ session w1
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT bal FROM bank WHERE id = 'Y';
UPDATE bank SET bal = bal + 20 WHERE id = 'Y';
COMMIT;
--@ session ro
BEGIN ISOLATION LEVEL SERIALIZABLE READ ONLY;
SELECT id, bal FROM bank ORDER BY id;
COMMIT;
--@ session w2
--@ error 40001
UPDATE bank SET bal = bal - 11 WHERE id = 'X';
ROLLBACK;
-- DEFERRABLE: the reader waits for a snapshot that cannot take part in an
-- anomaly, and the penalty goes through.
--@ session main
UPDATE bank SET bal = 0;
--@ session w2
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT id, bal FROM bank ORDER BY id;
--@ session w1
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT bal FROM bank WHERE id = 'Y';
UPDATE bank SET bal = bal + 20 WHERE id = 'Y';
COMMIT;
--@ session rod
BEGIN ISOLATION LEVEL SERIALIZABLE READ ONLY DEFERRABLE;
--@ async
SELECT id, bal FROM bank ORDER BY id;
--@ session main
SELECT application_name, state,
       CASE WHEN state = 'active' THEN wait_event_type || ':' || wait_event END AS waits_for
FROM pg_stat_activity WHERE application_name = 'rod';
--@ session w2
UPDATE bank SET bal = bal - 11 WHERE id = 'X';
COMMIT;
--@ await rod
--@ session rod
COMMIT;
--@ session main
SELECT id, bal FROM bank ORDER BY id;
SELECT * FROM act ORDER BY session;
