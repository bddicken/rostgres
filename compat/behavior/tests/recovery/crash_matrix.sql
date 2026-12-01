-- Crashes at many points in the life of the data, and what the pages look
-- like once the server has replayed its WAL.
--
-- Every `--@ restart immediate` follows a committed write (a row in
-- "crashes"): its commit flushes all the WAL written before it, so what
-- recovery replays is the same on every run.  After each crash the test
-- reads every table (digest(): row count and a hash over the rows), then
-- looks at the pages themselves with pageinspect, pg_visibility, amcheck,
-- pgstattuple, pg_freespacemap and pgrowlocks.
--
-- What can be looked at after a crash, and what not:
--
-- - Never an LSN (page_header's lsn, gist_page_opaque_info's nsn), a page
--   checksum (it covers the LSN), or a WAL file name.
-- - Hint bits (HEAP_XMIN_COMMITTED and the like, and LP_DEAD in indexes)
--   are not WAL-logged once a page has had its full-page image since the
--   last checkpoint, so whether they survive a crash depends on whether
--   the buffer happened to be written out before it.  Here nothing is:
--   the data fits in shared_buffers many times over, the background
--   writer has nothing to evict and the only checkpoints are the test's
--   own, so the hints a crash loses are the same on every run (scene 1
--   shows them gone, then set again by the first read).  tuples() reports
--   them apart ("hints"), so that a larger test can leave them out.
-- - An open transaction does not survive to the crash: `--@ restart`
--   closes every session first, and a backend that loses its client aborts
--   its transaction before the server is stopped.  Its abort record is
--   left for the WAL writer to flush, so it may or may not be on disk at
--   the crash.  Whether it was decides whether the file of a table created
--   in that transaction is still there after recovery (replay re-creates
--   it, and only the abort record would remove it again), so scene 13 does
--   not look for that file.  A prepared transaction is the only kind that
--   is really in flight at a crash here.
-- - GiST inserts break ties between equally good subtrees at random
--   (gistchoose), so the shape of a GiST index filled by inserts differs
--   from run to run.  Its answers are compared, not its pages, and it is
--   rebuilt (a sorted build, which is deterministic) before the end.

--@ config max_prepared_transactions = 5

CREATE EXTENSION pageinspect;
CREATE EXTENSION pg_visibility;
CREATE EXTENSION amcheck;
CREATE EXTENSION pgstattuple;
CREATE EXTENSION pg_freespacemap;
CREATE EXTENSION pgrowlocks;
SELECT name, setting FROM pg_settings
WHERE name IN ('data_checksums', 'full_page_writes', 'wal_level', 'wal_log_hints',
               'max_prepared_transactions', 'block_size')
ORDER BY name;

CREATE TABLE crashes (n int PRIMARY KEY, note text NOT NULL);
CREATE TABLE paths (name text PRIMARY KEY, path text NOT NULL);

-- Every ordinary table of the schema: persistence, rows, a hash over them.
CREATE FUNCTION digest() RETURNS TABLE (tbl name, persistence "char", n bigint, h bigint)
LANGUAGE plpgsql AS $$
DECLARE
    r record;
BEGIN
    FOR r IN
        SELECT c.oid, c.relname, c.relpersistence FROM pg_class c
        WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r'
        ORDER BY c.relname
    LOOP
        tbl := r.relname;
        persistence := r.relpersistence;
        EXECUTE format('SELECT count(*), coalesce(sum(hashtext(t::text)), 0) FROM %s t',
                       r.oid::regclass)
            INTO n, h;
        RETURN NEXT;
    END LOOP;
END
$$;

-- The line pointers and tuple headers of one heap page.  "flags" are the
-- infomask bits that WAL replay restores (a frozen xmin among them);
-- "hints" are the four hint bits, set lazily and not logged.
CREATE FUNCTION tuples(rel regclass, blk int)
RETURNS TABLE (lp int, lp_flags int, lp_len int, xmin xid, xmax xid, ctid tid,
               flags text[], hints text[])
LANGUAGE sql AS $$
    SELECT h.lp, h.lp_flags, h.lp_len, h.t_xmin, h.t_xmax, h.t_ctid,
           ARRAY(SELECT f FROM unnest(m.raw_flags) f
                 WHERE f NOT IN ('HEAP_XMIN_COMMITTED', 'HEAP_XMIN_INVALID',
                                 'HEAP_XMAX_COMMITTED', 'HEAP_XMAX_INVALID')
                 ORDER BY f)
           || ARRAY(SELECT f FROM unnest(m.combined_flags) f ORDER BY f),
           ARRAY(SELECT f FROM unnest(m.raw_flags) f
                 WHERE f IN ('HEAP_XMIN_COMMITTED', 'HEAP_XMIN_INVALID',
                             'HEAP_XMAX_COMMITTED', 'HEAP_XMAX_INVALID')
                 ORDER BY f)
    FROM heap_page_items(get_raw_page(rel::text, blk)) h
    LEFT JOIN LATERAL heap_tuple_infomask_flags(h.t_infomask, h.t_infomask2) m ON true
    ORDER BY h.lp
$$;

-- The size of a file under the data directory, null if there is none.
CREATE FUNCTION file_size(p text) RETURNS bigint
LANGUAGE sql AS $$ SELECT (pg_stat_file(p, true)).size $$;

-- ---------------------------------------------------------------------
-- 1. A crash right after a bulk load: nothing of it was ever checkpointed.
-- ---------------------------------------------------------------------
CREATE TABLE bulk (id int PRIMARY KEY, grp int NOT NULL, pad text NOT NULL);
INSERT INTO bulk
SELECT g, g % 17, repeat(chr(65 + g % 26), 10 + g % 40) FROM generate_series(1, 30000) g;
CREATE INDEX bulk_grp ON bulk (grp, id);
CREATE SEQUENCE seq1;
CREATE UNLOGGED SEQUENCE useq;
SELECT nextval('seq1'), nextval('seq1'), nextval('seq1'), nextval('useq'), nextval('useq');
INSERT INTO crashes VALUES (1, 'right after a bulk load');

--@ restart immediate

SELECT string_agg(n::text, ' ' ORDER BY n) AS crashes,
       pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM crashes;
-- the pages as replay left them, before anything reads the table
SELECT lower, upper, special, pagesize, version, flags, prune_xid
FROM page_header(get_raw_page('bulk', 0));
SELECT * FROM tuples('bulk', 0) WHERE lp <= 3;
SELECT * FROM pg_visibility_map_summary('bulk');
SELECT pg_relation_size('bulk') / 8192 AS heap_pages,
       pg_relation_size('bulk_pkey') / 8192 AS pkey_pages,
       pg_relation_size('bulk_grp') / 8192 AS grp_pages;
SELECT count(*), count(*) FILTER (WHERE avail > 0), sum(avail) FROM pg_freespace('bulk');
-- a full read sets hint bits and, in 19, marks pages all-visible
SELECT * FROM digest();
SELECT * FROM tuples('bulk', 0) WHERE lp <= 3;
SELECT * FROM pg_visibility_map_summary('bulk');
SELECT bt_index_check('bulk_pkey', true), bt_index_check('bulk_grp', true),
       (SELECT count(*) FROM verify_heapam('bulk')) AS heap_problems;
SELECT magic, version, root, level, fastroot, fastlevel, allequalimage FROM bt_metap('bulk_pkey');
SELECT blkno, type, live_items, dead_items, avg_item_size, free_size, btpo_prev, btpo_next, btpo_level
FROM bt_page_stats('bulk_pkey', 3);
SELECT table_len, tuple_count, tuple_len, dead_tuple_count, dead_tuple_len, free_space
FROM pgstattuple('bulk');
SELECT version, tree_level, index_size, root_block_no, internal_pages, leaf_pages,
       empty_pages, deleted_pages, avg_leaf_density, leaf_fragmentation
FROM pgstatindex('bulk_grp');
SELECT id, grp, pad FROM bulk WHERE id IN (1, 2, 15000, 29999, 30000) ORDER BY id;
-- the logged sequence goes on from what it had logged, the unlogged one starts over
SELECT nextval('seq1'), nextval('useq');

-- ---------------------------------------------------------------------
-- 2. A crash after updates that made HOT chains, some already pruned.
-- ---------------------------------------------------------------------
CREATE TABLE hot (id int PRIMARY KEY, v int NOT NULL, pad text NOT NULL) WITH (fillfactor = 50);
INSERT INTO hot SELECT g, 0, repeat('h', 40) FROM generate_series(1, 120) g;
UPDATE hot SET v = v + 1 WHERE id <= 6;
UPDATE hot SET v = v + 1 WHERE id <= 3;
UPDATE hot SET v = v + 1 WHERE id = 1;
SELECT * FROM tuples('hot', 0) WHERE lp_flags <> 1 OR xmax::text <> '0' OR 'HEAP_ONLY_TUPLE' = ANY (flags);
SELECT lower, upper, flags, prune_xid FROM page_header(get_raw_page('hot', 0));
INSERT INTO crashes VALUES (2, 'after HOT updates');

--@ restart immediate

SELECT string_agg(n::text, ' ' ORDER BY n) AS crashes,
       pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM crashes;
-- before any read could prune the page
SELECT lp, lp_flags, lp_len, xmin, xmax, ctid, flags FROM tuples('hot', 0)
WHERE lp_flags <> 1 OR xmax::text <> '0' OR 'HEAP_ONLY_TUPLE' = ANY (flags);
SELECT lower, upper, flags, prune_xid FROM page_header(get_raw_page('hot', 0));
SELECT id, v FROM hot WHERE id <= 7 ORDER BY id;
-- that read pruned the page and set the hint bits of what it saw
SELECT * FROM tuples('hot', 0) WHERE lp_flags <> 1 OR xmax::text <> '0' OR 'HEAP_ONLY_TUPLE' = ANY (flags);
VACUUM hot;
SELECT lp, lp_flags, lp_len, xmin, ctid, flags FROM tuples('hot', 0)
WHERE lp_flags <> 1 OR 'HEAP_ONLY_TUPLE' = ANY (flags);
SELECT * FROM pg_visibility('hot') ORDER BY blkno;
SELECT bt_index_check('hot_pkey', true), (SELECT count(*) FROM verify_heapam('hot')) AS heap_problems;

-- ---------------------------------------------------------------------
-- 3. A crash after a page was pruned by a read, and after a DELETE of
--    everything in another table.
-- ---------------------------------------------------------------------
CREATE TABLE gone (id int NOT NULL, pad text NOT NULL);
INSERT INTO gone SELECT g, repeat('g', 60) FROM generate_series(1, 400) g;
DELETE FROM gone WHERE id % 3 = 0;
SELECT count(*), sum(id) FROM gone;
SELECT lp_flags, count(*) FROM tuples('gone', 0) GROUP BY lp_flags ORDER BY lp_flags;
CREATE TABLE emptied (id int PRIMARY KEY, pad text NOT NULL);
INSERT INTO emptied SELECT g, repeat('e', 30) FROM generate_series(1, 3000) g;
DELETE FROM emptied;
INSERT INTO crashes VALUES (3, 'after pruning and a DELETE of everything');

--@ restart immediate

SELECT string_agg(n::text, ' ' ORDER BY n) AS crashes,
       pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM crashes;
SELECT lp_flags, count(*) FROM tuples('gone', 0) GROUP BY lp_flags ORDER BY lp_flags;
SELECT lp, lp_flags, lp_len, xmin, xmax, ctid, flags FROM tuples('gone', 0) WHERE lp <= 4;
SELECT lower, upper, flags, prune_xid FROM page_header(get_raw_page('gone', 0));
SELECT lp, lp_flags, lp_len, xmin, xmax, ctid, flags FROM tuples('emptied', 0) WHERE lp <= 2;
SELECT table_len, tuple_count, dead_tuple_count, dead_tuple_len FROM pgstattuple('emptied');
SELECT * FROM digest();
SELECT lp, lp_flags, lp_len FROM tuples('emptied', 0) WHERE lp <= 2;
VACUUM emptied;
SELECT pg_relation_size('emptied') AS heap_bytes, relpages, reltuples
FROM pg_class WHERE relname = 'emptied';
SELECT tree_level, index_size, leaf_pages, empty_pages, deleted_pages FROM pgstatindex('emptied_pkey');
SELECT bt_index_check('emptied_pkey', true);
INSERT INTO emptied VALUES (1, 'back') RETURNING *, ctid;

-- ---------------------------------------------------------------------
-- 4. A crash after VACUUM set visibility-map bits, and after writes
--    cleared three of them again.
-- ---------------------------------------------------------------------
CREATE TABLE vis (id int PRIMARY KEY, grp int NOT NULL, pad text NOT NULL);
INSERT INTO vis SELECT g, g % 10, repeat('v', 50) FROM generate_series(1, 3000) g;
CHECKPOINT;
VACUUM vis;
SELECT * FROM pg_visibility_map_summary('vis');
UPDATE vis SET grp = -1 WHERE id = 5;
DELETE FROM vis WHERE id = 1500;
SELECT blkno, all_visible, all_frozen, pd_all_visible FROM pg_visibility('vis')
WHERE NOT all_visible OR NOT pd_all_visible ORDER BY blkno;
INSERT INTO crashes VALUES (4, 'after VACUUM set the visibility map');

--@ restart immediate

SELECT string_agg(n::text, ' ' ORDER BY n) AS crashes,
       pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM crashes;
SELECT blkno, all_visible, all_frozen, pd_all_visible FROM pg_visibility('vis')
WHERE NOT (all_visible AND all_frozen AND pd_all_visible) ORDER BY blkno;
SELECT * FROM pg_visibility_map_summary('vis');
SELECT (SELECT count(*) FROM pg_check_visible('vis')) AS not_visible,
       (SELECT count(*) FROM pg_check_frozen('vis')) AS not_frozen;
SELECT relpages, relallvisible, relallfrozen FROM pg_class WHERE relname = 'vis';
SELECT id, grp, ctid FROM vis WHERE grp = -1 OR id IN (4, 6, 1499, 1501) ORDER BY id;
-- every page scanned, so that each has its free space recorded
VACUUM (DISABLE_PAGE_SKIPPING) vis;
SELECT blkno, avail FROM pg_freespace('vis') WHERE avail > 0 ORDER BY blkno;

-- ---------------------------------------------------------------------
-- 5. A crash after VACUUM FREEZE.
-- ---------------------------------------------------------------------
VACUUM (FREEZE) vis;
SELECT * FROM pg_visibility_map_summary('vis');
SELECT * FROM tuples('vis', 1) WHERE lp <= 3;
INSERT INTO crashes VALUES (5, 'after VACUUM FREEZE');

--@ restart immediate

SELECT string_agg(n::text, ' ' ORDER BY n) AS crashes,
       pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM crashes;
SELECT * FROM pg_visibility_map_summary('vis');
SELECT (SELECT count(*) FROM pg_check_frozen('vis')) AS not_frozen;
-- a frozen xmin is both hint bits at once, and it is logged
SELECT * FROM tuples('vis', 1) WHERE lp <= 3;
SELECT relfrozenxid, age(relfrozenxid), relallvisible, relallfrozen FROM pg_class WHERE relname = 'vis';

-- ---------------------------------------------------------------------
-- 6. A crash with a transaction of more than 64 subtransactions open
--    (see the top of the file), and with a prepared one that has as many
--    and holds locks.
-- ---------------------------------------------------------------------
CREATE TABLE subx (id int NOT NULL, who text NOT NULL);
CREATE TABLE accounts (id int PRIMARY KEY, bal int NOT NULL);
INSERT INTO accounts SELECT g, 100 * g FROM generate_series(1, 5) g;
CREATE TABLE locked (x int);
INSERT INTO locked VALUES (1);

--@ session a_open
BEGIN;
INSERT INTO subx VALUES (0, 'open top');
SAVEPOINT s1;
INSERT INTO subx VALUES (1, 'open released');
RELEASE SAVEPOINT s1;
SAVEPOINT s2;
INSERT INTO subx VALUES (2, 'open rolled back');
ROLLBACK TO SAVEPOINT s2;
DO $$
BEGIN
    FOR i IN 10..79 LOOP
        BEGIN
            INSERT INTO subx VALUES (i, 'open loop');
            IF i % 10 = 0 THEN
                RAISE EXCEPTION 'undo %', i;
            END IF;
        EXCEPTION WHEN raise_exception THEN
            NULL;
        END;
    END LOOP;
END
$$;
SELECT count(*), count(DISTINCT xmin::text) FROM subx;

--@ session main
SELECT s.subxact_count, s.subxact_overflowed
FROM pg_stat_get_backend_idset() b,
     LATERAL pg_stat_get_backend_subxact(b) s
WHERE pg_stat_get_backend_pid(b) = (SELECT pid FROM pg_stat_activity WHERE application_name = 'a_open');

--@ session p
BEGIN;
INSERT INTO subx VALUES (100, 'prepared top');
SAVEPOINT s1;
INSERT INTO subx VALUES (101, 'prepared released');
RELEASE SAVEPOINT s1;
SAVEPOINT s2;
INSERT INTO subx VALUES (102, 'prepared rolled back');
ROLLBACK TO SAVEPOINT s2;
DO $$
BEGIN
    FOR i IN 110..179 LOOP
        BEGIN
            INSERT INTO subx VALUES (i, 'prepared loop');
            IF i % 10 = 0 THEN
                RAISE EXCEPTION 'undo %', i;
            END IF;
        EXCEPTION WHEN raise_exception THEN
            NULL;
        END;
    END LOOP;
END
$$;
UPDATE accounts SET bal = bal - 10 WHERE id = 1;
LOCK TABLE locked IN EXCLUSIVE MODE;
PREPARE TRANSACTION 'big';

--@ session main
SELECT gid, owner, database FROM pg_prepared_xacts ORDER BY gid;
INSERT INTO crashes VALUES (6, 'with an open and a prepared transaction');

--@ restart immediate

SELECT string_agg(n::text, ' ' ORDER BY n) AS crashes,
       pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM crashes;
SELECT * FROM digest();
SELECT gid, owner, database FROM pg_prepared_xacts ORDER BY gid;
SELECT l.locktype, c.relname, l.mode, l.granted
FROM pg_locks l LEFT JOIN pg_class c ON c.oid = l.relation
WHERE l.pid IS NULL AND l.locktype = 'relation'
ORDER BY 1, 2, 3;
--@ error 55P03
SELECT * FROM accounts WHERE id = 1 FOR UPDATE NOWAIT;
BEGIN;
--@ error 55P03
LOCK TABLE locked IN SHARE MODE NOWAIT;
ROLLBACK;
--@ session w
--@ async
UPDATE accounts SET bal = bal + 1 WHERE id = 1 RETURNING *;
--@ session main
SELECT a.application_name, l.locktype, l.mode, l.granted
FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
WHERE a.application_name = 'w' AND NOT l.granted;
COMMIT PREPARED 'big';
--@ await w
--@ session main
SELECT id, bal FROM accounts ORDER BY id;
SELECT who, count(*), sum(id), min(id), max(id) FROM subx GROUP BY who ORDER BY who;
SELECT pg_xact_status(xmin::text::xid8) AS status, count(*), min(lp), max(lp)
FROM tuples('subx', 0) GROUP BY 1 ORDER BY 1;
SELECT count(*) FROM verify_heapam('subx');

-- ---------------------------------------------------------------------
-- 7. A crash with a row share-locked by three transactions at once: a
--    multixact, two of whose members are prepared.
-- ---------------------------------------------------------------------
CREATE TABLE shared_rows (id int PRIMARY KEY, v text NOT NULL);
INSERT INTO shared_rows SELECT g, 'row ' || g FROM generate_series(1, 5) g;
--@ session m1
BEGIN;
SELECT id FROM shared_rows WHERE id <= 3 ORDER BY id FOR SHARE;
--@ session m2
BEGIN;
SELECT id FROM shared_rows WHERE id <= 2 ORDER BY id FOR SHARE;
--@ session m3
BEGIN;
SELECT id FROM shared_rows WHERE id IN (1, 4) ORDER BY id FOR KEY SHARE;
--@ session m1
PREPARE TRANSACTION 'm1';
--@ session m2
PREPARE TRANSACTION 'm2';
--@ session main
SELECT locked_row, multi, array_length(xids, 1) AS lockers, modes
FROM pgrowlocks('shared_rows') ORDER BY locked_row;
INSERT INTO crashes VALUES (7, 'with a multixact on a row');

--@ restart immediate

SELECT string_agg(n::text, ' ' ORDER BY n) AS crashes,
       pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM crashes;
SELECT lp, xmax, flags FROM tuples('shared_rows', 0) ORDER BY lp;
SELECT m.* FROM tuples('shared_rows', 0) t, LATERAL pg_get_multixact_members(t.xmax) m
WHERE t.lp = 1 ORDER BY m.xid::text::bigint;
SELECT locked_row, locker, multi, xids, modes FROM pgrowlocks('shared_rows') ORDER BY locked_row;
--@ error 55P03
SELECT id FROM shared_rows WHERE id = 1 FOR UPDATE NOWAIT;
SELECT id FROM shared_rows WHERE id = 2 FOR SHARE NOWAIT;
COMMIT PREPARED 'm1';
ROLLBACK PREPARED 'm2';
SELECT count(*) FROM pgrowlocks('shared_rows');
UPDATE shared_rows SET v = v || ' updated' WHERE id <= 4 RETURNING *;

-- ---------------------------------------------------------------------
-- 8. A crash after CREATE INDEX, and after inserts that split hash,
--    GiST and SP-GiST pages.  A checkpoint first, so that the crash
--    replays only this scene.
-- ---------------------------------------------------------------------
CHECKPOINT;
CREATE INDEX bulk_pad ON bulk (pad);
CREATE TABLE pts (id int NOT NULL, p point NOT NULL);
INSERT INTO pts SELECT g, point(g % 211, (g * 37) % 197) FROM generate_series(1, 8000) g;
CREATE INDEX pts_gist ON pts USING gist (p);
CREATE INDEX pts_spgist ON pts USING spgist (p);
INSERT INTO pts SELECT g, point(g % 211, (g * 37) % 197) FROM generate_series(8001, 20000) g;
CREATE TABLE hk (k int NOT NULL);
CREATE INDEX hk_hash ON hk USING hash (k);
INSERT INTO hk SELECT g % 5000 FROM generate_series(1, 20000) g;
INSERT INTO crashes VALUES (8, 'after index builds and page splits');

--@ restart immediate

SELECT string_agg(n::text, ' ' ORDER BY n) AS crashes,
       pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM crashes;
SELECT bt_index_check('bulk_pad', true);
SELECT magic, version, ntuples, ffactor, bsize, bmsize, bmshift, maxbucket, highmask, lowmask,
       ovflpoint, firstfree, nmaps, spares[1:12], mapp[1:2]
FROM hash_metapage_info(get_raw_page('hk_hash', 0));
SELECT version, bucket_pages, overflow_pages, bitmap_pages, unused_pages, live_items, dead_items
FROM pgstathashindex('hk_hash');
SELECT rightlink, flags FROM gist_page_opaque_info(get_raw_page('pts_gist', 0));
SELECT pg_relation_size('pts_spgist') / 8192 AS spgist_pages, pg_relation_size('hk_hash') / 8192 AS hash_pages;
SET enable_seqscan = off;
SET enable_indexonlyscan = off;
BEGIN;
DROP INDEX pts_spgist;
EXPLAIN (COSTS OFF) SELECT count(*) FROM pts WHERE p <@ box '((10,10),(60,40))';
SELECT count(*), sum(id) FROM pts WHERE p <@ box '((10,10),(60,40))';
SELECT id FROM pts ORDER BY p <-> point(100, 100), id LIMIT 5;
ROLLBACK;
BEGIN;
DROP INDEX pts_gist;
EXPLAIN (COSTS OFF) SELECT count(*) FROM pts WHERE p <@ box '((10,10),(60,40))';
SELECT count(*), sum(id) FROM pts WHERE p <@ box '((10,10),(60,40))';
SELECT id FROM pts ORDER BY p <-> point(100, 100), id LIMIT 5;
ROLLBACK;
EXPLAIN (COSTS OFF) SELECT count(*) FROM hk WHERE k IN (0, 77, 4999);
SELECT count(*), sum(k) FROM hk WHERE k IN (0, 77, 4999);
RESET ALL;
SET enable_indexscan = off;
SET enable_bitmapscan = off;
SELECT count(*), sum(id) FROM pts WHERE p <@ box '((10,10),(60,40))';
SELECT id FROM pts ORDER BY p <-> point(100, 100), id LIMIT 5;
SELECT count(*), sum(k) FROM hk WHERE k IN (0, 77, 4999);
RESET ALL;
REINDEX INDEX pts_gist;
SELECT pg_relation_size('pts_gist') / 8192 AS gist_pages;

-- ---------------------------------------------------------------------
-- 9. A crash after REINDEX, CLUSTER and VACUUM FULL: new files for
--    old relations.
-- ---------------------------------------------------------------------
INSERT INTO paths VALUES
    ('bulk_grp before', pg_relation_filepath('bulk_grp')),
    ('hot before', pg_relation_filepath('hot')),
    ('vis before', pg_relation_filepath('vis'));
REINDEX INDEX bulk_grp;
CLUSTER hot USING hot_pkey;
VACUUM FULL vis;
INSERT INTO paths VALUES
    ('bulk_grp after', pg_relation_filepath('bulk_grp')),
    ('hot after', pg_relation_filepath('hot')),
    ('vis after', pg_relation_filepath('vis'));
-- the old main forks stay behind, empty, until the next checkpoint
SELECT name, file_size(path) FROM paths ORDER BY name;
INSERT INTO crashes VALUES (9, 'after REINDEX, CLUSTER and VACUUM FULL');

--@ restart immediate

SELECT string_agg(n::text, ' ' ORDER BY n) AS crashes,
       pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM crashes;
SELECT name, path, file_size(path) FROM paths ORDER BY name;
SELECT c.relname, file_size(pg_relation_filepath(c.oid)) = pg_relation_size(c.oid) AS complete,
       pg_relation_size(c.oid) / 8192 AS pages
FROM pg_class c WHERE c.relname IN ('bulk_grp', 'hot', 'vis', 'hot_pkey', 'vis_pkey') ORDER BY 1;
SELECT bt_index_check('bulk_grp', true), bt_index_check('hot_pkey', true), bt_index_check('vis_pkey', true),
       (SELECT count(*) FROM verify_heapam('vis')) AS heap_problems;
SELECT * FROM pg_visibility_map_summary('vis');
SELECT lp, lp_flags, xmin, xmax, ctid, flags FROM tuples('hot', 0) WHERE lp <= 8;
SELECT * FROM digest();

-- ---------------------------------------------------------------------
-- 10. A crash after TRUNCATE, after DROP TABLE committed and rolled back,
--     and after ALTER TABLE rewrote a table.
-- ---------------------------------------------------------------------
CREATE TABLE t_trunc (x int PRIMARY KEY);
INSERT INTO t_trunc SELECT generate_series(1, 2000);
CREATE TABLE t_drop (x int PRIMARY KEY);
INSERT INTO t_drop SELECT generate_series(1, 2000);
CREATE TABLE t_keep (x int PRIMARY KEY);
INSERT INTO t_keep SELECT generate_series(1, 2000);
INSERT INTO paths VALUES
    ('t_trunc before', pg_relation_filepath('t_trunc')),
    ('t_drop', pg_relation_filepath('t_drop')),
    ('t_drop_pkey', pg_relation_filepath('t_drop_pkey')),
    ('accounts before', pg_relation_filepath('accounts'));
CHECKPOINT;
TRUNCATE t_trunc;
INSERT INTO t_trunc VALUES (7), (8), (9);
DROP TABLE t_drop;
BEGIN;
DROP TABLE t_keep;
ROLLBACK;
ALTER TABLE accounts ALTER COLUMN bal TYPE bigint;
ALTER TABLE accounts ADD COLUMN note text NOT NULL DEFAULT 'none';
INSERT INTO paths VALUES
    ('t_trunc after', pg_relation_filepath('t_trunc')),
    ('accounts after', pg_relation_filepath('accounts'));
SELECT name, file_size(path) FROM paths WHERE name LIKE 't\_%' OR name LIKE 'accounts%' ORDER BY name;
INSERT INTO crashes VALUES (10, 'after TRUNCATE, DROP and a rewrite');

--@ restart immediate

SELECT string_agg(n::text, ' ' ORDER BY n) AS crashes,
       pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM crashes;
SELECT name, path, file_size(path) FROM paths WHERE name LIKE 't\_%' OR name LIKE 'accounts%' ORDER BY name;
SELECT x FROM t_trunc ORDER BY x;
SELECT count(*), sum(x) FROM t_keep;
SELECT bt_index_check('t_keep_pkey', true), bt_index_check('t_trunc_pkey', true), bt_index_check('accounts_pkey', true);
SELECT attname, atttypid::regtype, atthasmissing FROM pg_attribute
WHERE attrelid = 'accounts'::regclass AND attnum > 0 ORDER BY attnum;
SELECT * FROM accounts ORDER BY id;
SELECT relname FROM pg_class WHERE relname LIKE 't\_%' ORDER BY 1;

-- ---------------------------------------------------------------------
-- 11. Unlogged relations: a clean restart keeps them, a crash resets
--     them.  A table switched LOGGED -> UNLOGGED -> LOGGED is kept.
-- ---------------------------------------------------------------------
CREATE UNLOGGED TABLE ucache (k int PRIMARY KEY, v text NOT NULL);
CREATE INDEX ucache_v ON ucache (v);
INSERT INTO ucache SELECT g, 'u' || g FROM generate_series(1, 1000) g;
CREATE TABLE flip (k int PRIMARY KEY, v text NOT NULL);
INSERT INTO flip SELECT g, 'f' || g FROM generate_series(1, 500) g;
ALTER TABLE flip SET UNLOGGED;
INSERT INTO flip VALUES (501, 'while unlogged');
ALTER TABLE flip SET LOGGED;
CREATE TABLE flop (k int PRIMARY KEY);
INSERT INTO flop SELECT generate_series(1, 300);
ALTER TABLE flop SET UNLOGGED;
SELECT nextval('useq');
INSERT INTO paths VALUES ('ucache', pg_relation_filepath('ucache'));

--@ restart fast

SELECT * FROM digest();
SELECT nextval('useq'), nextval('seq1');
SELECT relname, relpersistence FROM pg_class WHERE relname IN ('ucache', 'ucache_v', 'flip', 'flip_pkey', 'flop') ORDER BY 1;
INSERT INTO ucache VALUES (1001, 'after a clean restart');
INSERT INTO crashes VALUES (11, 'with unlogged tables');

--@ restart immediate

SELECT string_agg(n::text, ' ' ORDER BY n) AS crashes,
       pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM crashes;
SELECT * FROM digest();
SELECT file_size(path) AS main, file_size(path || '_init') AS init FROM paths WHERE name = 'ucache';
SELECT pg_relation_size('ucache'), pg_relation_size('ucache_pkey'), pg_relation_size('ucache_v');
SELECT bt_index_check('ucache_pkey', true), bt_index_check('ucache_v', true);
SELECT nextval('useq'), nextval('seq1');
INSERT INTO ucache VALUES (1, 'again'), (2, 'again');
SET enable_seqscan = off;
SELECT k, v FROM ucache WHERE k = 2;
RESET enable_seqscan;
SELECT k FROM flip WHERE k IN (1, 500, 501) ORDER BY k;

-- ---------------------------------------------------------------------
-- 12. A crash right after large TOAST values, a GIN pending list, BRIN
--     summarisation and a run of nextval().
-- ---------------------------------------------------------------------
CREATE TABLE docs (id int PRIMARY KEY, body text NOT NULL);
INSERT INTO docs
SELECT d, (SELECT string_agg(md5(d || ':' || i), '') FROM generate_series(1, 300 * d) i)
FROM generate_series(1, 5) d;
INSERT INTO docs VALUES (6, repeat('squeeze me ', 20000));
CREATE TABLE words (id int NOT NULL, tags text[] NOT NULL);
CREATE INDEX words_gin ON words USING gin (tags) WITH (fastupdate = on);
INSERT INTO words SELECT g, ARRAY['w' || g % 13, 'x' || g % 7] FROM generate_series(1, 3000) g;
SELECT n_pending_pages > 0 AS pending, n_pending_tuples FROM gin_metapage_info(get_raw_page('words_gin', 0));
CREATE TABLE nums (n int NOT NULL, pad text NOT NULL);
INSERT INTO nums SELECT g, repeat('n', 100) FROM generate_series(1, 2000) g;
CREATE INDEX nums_brin ON nums USING brin (n) WITH (pages_per_range = 2, autosummarize = off);
INSERT INTO nums SELECT g, repeat('n', 100) FROM generate_series(2001, 3000) g;
SELECT brin_summarize_new_values('nums_brin');
SELECT max(nextval('seq1')) FROM generate_series(1, 40);
INSERT INTO crashes VALUES (12, 'after TOAST, GIN and BRIN');

--@ restart immediate

SELECT string_agg(n::text, ' ' ORDER BY n) AS crashes,
       pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM crashes;
SELECT nextval('seq1');
SELECT id, length(body), md5(body), pg_column_size(body) < length(body) AS compressed FROM docs ORDER BY id;
SELECT table_len, tuple_count, tuple_len, dead_tuple_count
FROM pgstattuple((SELECT reltoastrelid FROM pg_class WHERE relname = 'docs'));
SELECT count(*) FROM verify_heapam('docs', check_toast => true);
SELECT pending_head, pending_tail, tail_free_size, n_pending_pages, n_pending_tuples, version
FROM gin_metapage_info(get_raw_page('words_gin', 0));
SELECT gin_index_check('words_gin');
SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT count(*) FROM words WHERE tags @> ARRAY['w3', 'x5'];
SELECT count(*), sum(id) FROM words WHERE tags @> ARRAY['w3', 'x5'];
SELECT gin_clean_pending_list('words_gin') > 0 AS cleaned;
SELECT pending_head, pending_tail, n_pending_pages, n_pending_tuples FROM gin_metapage_info(get_raw_page('words_gin', 0));
SELECT gin_index_check('words_gin');
SELECT count(*), sum(id) FROM words WHERE tags @> ARRAY['w3', 'x5'];
SELECT magic, version, pagesperrange, lastrevmappage FROM brin_metapage_info(get_raw_page('nums_brin', 0));
SELECT itemoffset, blknum, attnum, allnulls, hasnulls, placeholder, empty, value
FROM brin_page_items(get_raw_page('nums_brin', 2), 'nums_brin') WHERE blknum IN (0, 2, 48, 50) ORDER BY blknum;
SELECT count(*), max(blknum) FROM brin_page_items(get_raw_page('nums_brin', 2), 'nums_brin');
EXPLAIN (COSTS OFF) SELECT count(*) FROM nums WHERE n BETWEEN 2500 AND 2600;
SELECT count(*), sum(n) FROM nums WHERE n BETWEEN 2500 AND 2600;
RESET enable_seqscan;
SET enable_bitmapscan = off;
SELECT count(*), sum(id) FROM words WHERE tags @> ARRAY['w3', 'x5'];
SELECT count(*), sum(n) FROM nums WHERE n BETWEEN 2500 AND 2600;
RESET enable_bitmapscan;

-- ---------------------------------------------------------------------
-- 13. A crash after one transaction created and filled a table (and was
--     aborted when its session closed: see the top of the file) and
--     another, prepared, did the same.
-- ---------------------------------------------------------------------
--@ session a_new
BEGIN;
CREATE TABLE fresh (id int PRIMARY KEY, v text NOT NULL);
INSERT INTO fresh SELECT g, 'fresh ' || g FROM generate_series(1, 1000) g;
--@ session p
BEGIN;
CREATE TABLE made_in_2pc (id int PRIMARY KEY, v text NOT NULL);
INSERT INTO made_in_2pc SELECT g, 'two-phase ' || g FROM generate_series(1, 700) g;
PREPARE TRANSACTION 'mk';
--@ session main
SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
WHERE a.application_name = 'a_new' AND l.locktype = 'relation' AND l.mode = 'AccessExclusiveLock';
INSERT INTO crashes VALUES (13, 'with a table created in an open and in a prepared transaction');

--@ restart immediate

SELECT string_agg(n::text, ' ' ORDER BY n) AS crashes,
       pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM crashes;
SELECT relname FROM pg_class WHERE relname IN ('fresh', 'made_in_2pc') ORDER BY 1;
SELECT gid FROM pg_prepared_xacts ORDER BY gid;
COMMIT PREPARED 'mk';
SELECT count(*), sum(id) FROM made_in_2pc;
SELECT bt_index_check('made_in_2pc_pkey', true);
CREATE TABLE fresh (id int PRIMARY KEY, v text NOT NULL);
INSERT INTO fresh VALUES (1, 'second try');

-- ---------------------------------------------------------------------
-- 14. A crash just after a checkpoint: almost nothing to replay.  Then a
--     smart shutdown, which waits for its clients.
-- ---------------------------------------------------------------------
UPDATE bulk SET pad = lower(pad) WHERE id % 1000 = 0;
INSERT INTO crashes VALUES (14, 'just after a checkpoint');
CHECKPOINT;

--@ restart immediate

SELECT string_agg(n::text, ' ' ORDER BY n) AS crashes,
       pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM crashes;
SELECT count(*), sum(id) FILTER (WHERE pad = lower(pad)) FROM bulk;
SELECT bt_index_check('bulk_pkey', true), bt_index_check('bulk_pad', true), bt_index_check('bulk_grp', true);
SELECT n_pending_pages, n_pending_tuples FROM gin_metapage_info(get_raw_page('words_gin', 0));

--@ restart smart

SELECT * FROM digest();
SELECT nextval('seq1'), nextval('useq');
SELECT string_agg(n::text, ' ' ORDER BY n) AS crashes,
       pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM crashes;
