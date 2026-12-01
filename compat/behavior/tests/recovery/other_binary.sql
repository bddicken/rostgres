-- The data directory changes hands at every restart.
--
-- Every restart here is a swap: the cluster is started on the other
-- server's binaries, after a clean shutdown (fast) or after a crash
-- (immediate), when the other server must replay WAL the first one wrote.
-- Against the oracle, each side alternates between the two servers, so
-- every page, index, SLRU, two-phase state file and WAL record below is
-- written by one and read by the other, then written again on top.
--
-- After each swap the test reads everything (digest(): rows and a hash
-- over them; checks(): amcheck, verify_heapam and pg_visibility for every
-- relation; answers(): the same queries through each index access method
-- and through a sequential scan) and then writes more.
--
-- As in crash_matrix.sql: a committed write comes last before every crash,
-- no LSN, checksum or time is ever selected, and the shape of a GiST index
-- filled by inserts is not compared (gistchoose breaks ties at random); it
-- is rebuilt by a sorted build before the end.

--@ config max_prepared_transactions = 5

CREATE EXTENSION pageinspect;
CREATE EXTENSION pg_visibility;
CREATE EXTENSION amcheck;
CREATE EXTENSION pgstattuple;
CREATE EXTENSION pg_freespacemap;
CREATE EXTENSION pgrowlocks;

-- What the two servers must agree on to share a data directory at all.
SELECT pg_control_version, catalog_version_no FROM pg_control_system();
SELECT * FROM pg_control_init();

CREATE TABLE swaps (n int PRIMARY KEY, note text NOT NULL);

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

-- amcheck on every btree and GIN index, verify_heapam (with TOAST) and
-- pg_visibility's checks on every table.  A problem in an index raises an
-- error; in a table it is counted.
CREATE FUNCTION checks() RETURNS TABLE (rel name, am name, problems bigint)
LANGUAGE plpgsql AS $$
DECLARE
    r record;
BEGIN
    FOR r IN
        SELECT c.oid, c.relname, c.relkind, a.amname FROM pg_class c
        JOIN pg_am a ON a.oid = c.relam
        WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('r', 'i')
        ORDER BY c.relname
    LOOP
        rel := r.relname;
        am := r.amname;
        problems := 0;
        IF r.relkind = 'r' THEN
            problems := (SELECT count(*) FROM verify_heapam(r.oid, check_toast => true))
                      + (SELECT count(*) FROM pg_check_visible(r.oid))
                      + (SELECT count(*) FROM pg_check_frozen(r.oid));
        ELSIF r.amname = 'btree' THEN
            PERFORM bt_index_check(r.oid, true, true);
        ELSIF r.amname = 'gin' THEN
            PERFORM gin_index_check(r.oid);
        ELSE
            problems := NULL;
        END IF;
        RETURN NEXT;
    END LOOP;
END
$$;

-- The same question through one access method each, or with index scans
-- off: answers, and the scan nodes the plan used.
CREATE FUNCTION answers(how text) RETURNS TABLE (q text, n bigint, s bigint, scans text)
LANGUAGE plpgsql AS $$
DECLARE
    r record;
    line text;
BEGIN
    PERFORM set_config('enable_seqscan', CASE how WHEN 'index' THEN 'off' ELSE 'on' END, true);
    PERFORM set_config('enable_indexscan', CASE how WHEN 'index' THEN 'on' ELSE 'off' END, true);
    PERFORM set_config('enable_indexonlyscan', CASE how WHEN 'index' THEN 'on' ELSE 'off' END, true);
    PERFORM set_config('enable_bitmapscan', CASE how WHEN 'index' THEN 'on' ELSE 'off' END, true);
    FOR r IN
        SELECT * FROM (VALUES
            ('btree', 'SELECT count(*), sum(id) FROM items WHERE id BETWEEN 200 AND 1700'),
            ('btree expr', 'SELECT count(*), sum(id) FROM items WHERE lower(code) = ''c7'''),
            ('hash', 'SELECT count(*), sum(id) FROM items WHERE code = ''C17'''),
            ('gin', 'SELECT count(*), sum(id) FROM items WHERE tags @> ARRAY[''t3'', ''u2'']'),
            ('gist', 'SELECT count(*), sum(id) FROM items WHERE pt <@ box ''((10,10),(40,35))'''),
            ('gist knn', 'SELECT count(*), sum(id * rn) FROM (SELECT id, row_number() OVER () AS rn FROM (SELECT id FROM items ORDER BY pt <-> point(50, 50), id LIMIT 25) k) q'),
            ('spgist', 'SELECT count(*), sum(id) FROM items WHERE span @> 500'),
            ('brin', 'SELECT count(*), sum(id) FROM items WHERE seq_no BETWEEN 3000 AND 3150'),
            ('unlogged btree', 'SELECT count(*), coalesce(sum(k), 0) FROM ul WHERE k BETWEEN 10 AND 300')
        ) v(q, sql)
        WHERE v.q NOT LIKE 'unlogged%' OR to_regclass('ul') IS NOT NULL
    LOOP
        q := r.q;
        EXECUTE r.sql INTO n, s;
        scans := '';
        FOR line IN EXECUTE 'EXPLAIN (COSTS OFF) ' || r.sql LOOP
            IF line ~ '(Scan|Order By)' THEN
                scans := scans || ' ' || regexp_replace(trim(line), '^->\s*', '');
            END IF;
        END LOOP;
        RETURN NEXT;
    END LOOP;
END
$$;

-- Every btree index of the system catalogs, with heapallindexed.
CREATE FUNCTION catalog_check() RETURNS bigint
LANGUAGE sql AS $$
    SELECT count(bt_index_check(c.oid, true)::text)
    FROM pg_class c JOIN pg_am a ON a.oid = c.relam
    WHERE c.relnamespace = 'pg_catalog'::regnamespace AND c.relkind = 'i' AND a.amname = 'btree'
$$;

-- A view of the facts about the last checkpoint that do not depend on
-- WAL positions or the clock.
CREATE VIEW control AS
SELECT timeline_id, prev_timeline_id, full_page_writes, next_xid, next_oid,
       next_multixact_id, oldest_xid, oldest_xid_dbid, oldest_multi_xid, oldest_multi_dbid
FROM pg_control_checkpoint();

-- ---------------------------------------------------------------------
-- The first server loads everything.
-- ---------------------------------------------------------------------
CREATE TABLE items (
    id      int PRIMARY KEY,
    code    text NOT NULL,
    tags    text[] NOT NULL,
    pt      point NOT NULL,
    span    int4range NOT NULL,
    seq_no  int NOT NULL,
    payload text NOT NULL
);
INSERT INTO items
SELECT g, 'C' || g % 50, ARRAY['t' || g % 7, 'u' || g % 5],
       point(g % 101, (g * 7) % 103), int4range(g % 1000, g % 1000 + g % 17 + 1),
       g, repeat(chr(97 + g % 26), 20 + g % 60)
FROM generate_series(1, 5000) g;
CREATE INDEX items_code_hash ON items USING hash (code);
CREATE INDEX items_tags_gin ON items USING gin (tags) WITH (fastupdate = on);
CREATE INDEX items_pt_gist ON items USING gist (pt);
CREATE INDEX items_span_spgist ON items USING spgist (span);
CREATE INDEX items_seq_brin ON items USING brin (seq_no) WITH (pages_per_range = 2);
CREATE INDEX items_lower_code ON items (lower(code));

CREATE TABLE docs (id int PRIMARY KEY, body text NOT NULL);
INSERT INTO docs
SELECT d, (SELECT string_agg(md5(d || '/' || i), '') FROM generate_series(1, 250 * d) i)
FROM generate_series(1, 6) d;

-- One page whose rows were written by committed, aborted and sub-
-- transactions: the commit log is read through it.
CREATE TABLE ledger (id int NOT NULL, who text NOT NULL);
INSERT INTO ledger VALUES (1, 'committed 1');
BEGIN;
INSERT INTO ledger VALUES (2, 'aborted 1');
ROLLBACK;
BEGIN;
INSERT INTO ledger VALUES (3, 'top 1');
SAVEPOINT a;
INSERT INTO ledger VALUES (4, 'subcommitted 1');
SAVEPOINT b;
INSERT INTO ledger VALUES (5, 'subaborted 1');
ROLLBACK TO SAVEPOINT b;
COMMIT;

CREATE SEQUENCE tickets;
SELECT max(nextval('tickets')) FROM generate_series(1, 10);
VACUUM items;
SELECT * FROM pg_visibility_map_summary('items');
SELECT * FROM answers('index');
INSERT INTO swaps VALUES (1, 'loaded');

--@ restart fast swap

SELECT string_agg(n::text, ' ' ORDER BY n) AS swaps, pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM swaps;
SELECT * FROM control;
SELECT * FROM digest();
SELECT * FROM checks();
SELECT i.q, i.n, i.s, i.scans, s.scans AS seq_scans, (i.n, i.s) = (s.n, s.s) AS same
FROM answers('index') i JOIN answers('seq') s USING (q) ORDER BY q;
SELECT * FROM pg_visibility_map_summary('items');
SELECT count(*), sum(avail) FROM pg_freespace('items');
SELECT id, length(body), md5(body) FROM docs ORDER BY id;
SELECT id, who, pg_xact_status(xmin::text::xid8) FROM ledger ORDER BY id;
SELECT lp, pg_xact_status(t_xmin::text::xid8) FROM heap_page_items(get_raw_page('ledger', 0)) ORDER BY lp;
SELECT nextval('tickets');

-- The second server writes on top: HOT and cold updates, deletes,
-- inserts into every index, new TOAST values, the commit log.
UPDATE items SET payload = upper(payload) WHERE id % 97 = 0;
UPDATE items SET code = 'moved', tags = tags || 'moved'::text, pt = point(500, 500) WHERE id % 89 = 0;
DELETE FROM items WHERE id % 31 = 0;
INSERT INTO items
SELECT g, 'C' || g % 50, ARRAY['t' || g % 7, 'u' || g % 5, 'late'],
       point(g % 101, (g * 7) % 103), int4range(g % 1000, g % 1000 + 3),
       g, repeat(chr(65 + g % 26), 30)
FROM generate_series(5001, 7000) g;
SELECT brin_summarize_new_values('items_seq_brin');
UPDATE docs SET body = body || md5(body) WHERE id IN (2, 5);
INSERT INTO docs VALUES (7, repeat('padding ', 30000));
INSERT INTO ledger VALUES (6, 'committed 2');
BEGIN;
INSERT INTO ledger VALUES (7, 'aborted 2');
ROLLBACK;
SELECT max(nextval('tickets')) FROM generate_series(1, 5);
INSERT INTO swaps VALUES (2, 'written by both, then a crash');

--@ restart immediate swap

SELECT string_agg(n::text, ' ' ORDER BY n) AS swaps, pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM swaps;
SELECT * FROM control;
SELECT * FROM digest();
SELECT * FROM checks();
SELECT i.q, i.n, i.s, (i.n, i.s) = (s.n, s.s) AS same
FROM answers('index') i JOIN answers('seq') s USING (q) ORDER BY q;
SELECT n_pending_pages, n_pending_tuples FROM gin_metapage_info(get_raw_page('items_tags_gin', 0));
SELECT ntuples, maxbucket, highmask, lowmask, ovflpoint, firstfree, nmaps
FROM hash_metapage_info(get_raw_page('items_code_hash', 0));
SELECT id, length(body), md5(body) FROM docs ORDER BY id;
SELECT id, who, pg_xact_status(xmin::text::xid8) FROM ledger ORDER BY id;
SELECT lp, pg_xact_status(t_xmin::text::xid8) FROM heap_page_items(get_raw_page('ledger', 0)) ORDER BY lp;
SELECT nextval('tickets');

-- Transactions in flight: one with more than 64 subtransactions open (it
-- is aborted when the restart closes its session), one prepared with as
-- many that holds locks, and a multixact of two prepared lockers and an
-- open one.
CREATE TABLE subx (id int NOT NULL, who text NOT NULL);
CREATE TABLE lockme (x int);
INSERT INTO lockme VALUES (1);
--@ session o
BEGIN;
INSERT INTO subx VALUES (0, 'open');
DO $$
BEGIN
    FOR i IN 1..70 LOOP
        BEGIN
            INSERT INTO subx VALUES (i, 'open');
            IF i % 10 = 0 THEN RAISE EXCEPTION 'undo'; END IF;
        EXCEPTION WHEN raise_exception THEN NULL;
        END;
    END LOOP;
END
$$;
--@ session p
BEGIN;
INSERT INTO subx VALUES (100, 'prepared');
DO $$
BEGIN
    FOR i IN 101..170 LOOP
        BEGIN
            INSERT INTO subx VALUES (i, 'prepared');
            IF i % 10 = 0 THEN RAISE EXCEPTION 'undo'; END IF;
        EXCEPTION WHEN raise_exception THEN NULL;
        END;
    END LOOP;
END
$$;
UPDATE items SET payload = 'held by p1' WHERE id = 1;
LOCK TABLE lockme IN EXCLUSIVE MODE;
PREPARE TRANSACTION 'p1';
--@ session m1
BEGIN;
SELECT id FROM ledger WHERE id IN (1, 3) ORDER BY id FOR SHARE;
PREPARE TRANSACTION 'm1';
--@ session m2
BEGIN;
SELECT id FROM ledger WHERE id IN (1, 3, 6) ORDER BY id FOR SHARE;
PREPARE TRANSACTION 'm2';
--@ session m3
BEGIN;
SELECT id FROM ledger WHERE id = 1 FOR KEY SHARE;
--@ session main
SELECT locked_row, multi, array_length(xids, 1) AS lockers, modes FROM pgrowlocks('ledger') ORDER BY locked_row;
INSERT INTO swaps VALUES (3, 'crash with prepared transactions in the WAL only');

--@ restart immediate swap

SELECT string_agg(n::text, ' ' ORDER BY n) AS swaps, pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM swaps;
SELECT * FROM control;
SELECT gid, owner, database FROM pg_prepared_xacts ORDER BY gid;
SELECT l.locktype, c.relname, l.mode
FROM pg_locks l LEFT JOIN pg_class c ON c.oid = l.relation
WHERE l.pid IS NULL AND l.locktype = 'relation' ORDER BY 1, 2, 3;
SELECT locked_row, locker, multi, xids, modes FROM pgrowlocks('ledger') ORDER BY locked_row;
SELECT m.* FROM heap_page_items(get_raw_page('ledger', 0)) h, LATERAL pg_get_multixact_members(h.t_xmax) m
WHERE h.lp = 1 ORDER BY m.xid::text::bigint;
--@ error 55P03
SELECT id FROM items WHERE id = 1 FOR UPDATE NOWAIT;
--@ error 55P03
SELECT id FROM ledger WHERE id = 1 FOR UPDATE NOWAIT;
SELECT count(*) FROM subx;
COMMIT PREPARED 'm1';
-- p1 and m2 stay prepared across a checkpoint: it writes their state files
CHECKPOINT;
SELECT f FROM pg_ls_dir('pg_twophase') f ORDER BY f;
SELECT * FROM digest();
SELECT * FROM checks();
INSERT INTO items
SELECT g, 'C' || g % 50, ARRAY['t' || g % 7, 'third'], point(g % 101, (g * 7) % 103),
       int4range(g % 1000, g % 1000 + 9), g, 'third server'
FROM generate_series(7001, 7600) g;
UPDATE items SET span = int4range(500, 501) WHERE id BETWEEN 3000 AND 3010;
INSERT INTO swaps VALUES (4, 'state files written, clean stop');

--@ restart fast swap

SELECT string_agg(n::text, ' ' ORDER BY n) AS swaps, pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM swaps;
SELECT * FROM control;
SELECT gid FROM pg_prepared_xacts ORDER BY gid;
SELECT f FROM pg_ls_dir('pg_twophase') f ORDER BY f;
--@ session w
--@ async
UPDATE items SET payload = 'after p1' WHERE id = 1 RETURNING id, payload;
--@ session main
COMMIT PREPARED 'p1';
--@ await w
--@ session main
ROLLBACK PREPARED 'm2';
SELECT count(*) FROM pgrowlocks('ledger');
SELECT who, count(*), sum(id) FROM subx GROUP BY who ORDER BY who;
SELECT n_pending_pages, n_pending_tuples FROM gin_metapage_info(get_raw_page('items_tags_gin', 0));
SELECT gin_clean_pending_list('items_tags_gin') > 0 AS cleaned;
SELECT pg_xact_status(t_xmin::text::xid8) AS status, count(*)
FROM heap_page_items(get_raw_page('subx', 0)) GROUP BY 1 ORDER BY 1;
SELECT i.q, i.n, i.s, (i.n, i.s) = (s.n, s.s) AS same
FROM answers('index') i JOIN answers('seq') s USING (q) ORDER BY q;

-- DDL: the catalogs and their indexes change; a tablespace and a second
-- database appear.
ALTER TABLE items ADD COLUMN grade int NOT NULL DEFAULT 7;
ALTER TABLE items RENAME COLUMN payload TO body;
CREATE TYPE mood AS ENUM ('calm', 'busy');
ALTER TYPE mood ADD VALUE 'tired' BEFORE 'busy';
ALTER TABLE items ADD COLUMN mood mood;
UPDATE items SET mood = 'tired', grade = 9 WHERE id % 500 = 0;
CREATE VIEW busy_items AS SELECT id, code, grade, mood FROM items WHERE mood IS NOT NULL;
CREATE INDEX items_grade ON items (grade) WHERE grade <> 7;
COMMENT ON TABLE items IS 'crosses servers';
COPY (SELECT 1) TO PROGRAM 'mkdir @RUN@/ts1';
CREATE TABLESPACE ts1 LOCATION '@RUN@/ts1';
CREATE TABLE spaced (id int PRIMARY KEY, v text NOT NULL) TABLESPACE ts1;
INSERT INTO spaced SELECT g, 'in ts1 ' || g FROM generate_series(1, 800) g;
ALTER TABLE docs SET TABLESPACE ts1;
ALTER INDEX items_lower_code SET TABLESPACE ts1;
CREATE DATABASE db2;
--@ session d2 dbname=db2
CREATE EXTENSION amcheck;
CREATE TABLE notes (id int PRIMARY KEY, body text NOT NULL, tag text NOT NULL);
CREATE INDEX notes_tag ON notes USING hash (tag);
INSERT INTO notes SELECT g, 'note ' || g, 'tag' || g % 9 FROM generate_series(1, 1500) g;
CREATE SEQUENCE notes_seq;
SELECT max(nextval('notes_seq')) FROM generate_series(1, 3);
CREATE TABLE far (id int PRIMARY KEY) TABLESPACE ts1;
INSERT INTO far SELECT generate_series(1, 400);
--@ session main
INSERT INTO swaps VALUES (5, 'crash after DDL, a tablespace and a database');

--@ restart immediate swap

SELECT string_agg(n::text, ' ' ORDER BY n) AS swaps, pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM swaps;
SELECT * FROM control;
SELECT catalog_check();
SELECT attnum, attname, atttypid::regtype, atthasmissing, attmissingval FROM pg_attribute
WHERE attrelid = 'items'::regclass AND attnum > 0 ORDER BY attnum;
SELECT enumsortorder, enumlabel FROM pg_enum WHERE enumtypid = 'mood'::regtype ORDER BY enumsortorder;
SELECT pg_get_viewdef('busy_items'::regclass);
SELECT * FROM busy_items ORDER BY id;
SELECT obj_description('items'::regclass, 'pg_class');
SELECT spcname, pg_tablespace_location(oid) FROM pg_tablespace ORDER BY spcname;
SELECT c.relname, t.spcname, pg_relation_filepath(c.oid) ~ '^pg_tblspc/[0-9]+/PG_19_[0-9]+/[0-9]+/[0-9]+$' AS in_ts1
FROM pg_class c JOIN pg_tablespace t ON t.oid = c.reltablespace ORDER BY 1;
SELECT datname, dattablespace FROM pg_database ORDER BY datname;
SELECT * FROM digest();
SELECT * FROM checks();
SELECT i.q, i.n, i.s, (i.n, i.s) = (s.n, s.s) AS same
FROM answers('index') i JOIN answers('seq') s USING (q) ORDER BY q;
--@ session d2 dbname=db2
SELECT count(*), sum(hashtext(n::text)) FROM notes n;
SET enable_seqscan = off;
SELECT count(*), sum(id) FROM notes WHERE tag = 'tag4';
RESET enable_seqscan;
SELECT bt_index_parent_check('notes_pkey', true, true), bt_index_parent_check('far_pkey', true, true);
SELECT count(*), sum(id) FROM far;
SELECT nextval('notes_seq');
-- write on top, and crash again at once: the WAL goes back to the first
UPDATE notes SET body = body || ' (second)' WHERE id % 10 = 0;
INSERT INTO far SELECT generate_series(401, 600);
--@ session main
DELETE FROM spaced WHERE id % 4 = 0;
UPDATE items SET grade = grade + 1 WHERE id BETWEEN 100 AND 160;
INSERT INTO swaps VALUES (6, 'crash again, replay back');

--@ restart immediate swap

SELECT string_agg(n::text, ' ' ORDER BY n) AS swaps, pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM swaps;
SELECT * FROM control;
SELECT catalog_check();
SELECT * FROM digest();
SELECT * FROM checks();
SELECT i.q, i.n, i.s, (i.n, i.s) = (s.n, s.s) AS same
FROM answers('index') i JOIN answers('seq') s USING (q) ORDER BY q;
--@ session d2 dbname=db2
SELECT count(*), sum(hashtext(n::text)) FROM notes n;
SELECT count(*), sum(id) FROM far;
SELECT bt_index_parent_check('notes_pkey', true, true), bt_index_parent_check('far_pkey', true, true);
--@ session main

-- Unlogged relations, a frozen table, and the free-space map.
CREATE UNLOGGED TABLE ul (k int PRIMARY KEY, v text NOT NULL);
INSERT INTO ul SELECT g, 'ul ' || g FROM generate_series(1, 2000) g;
CREATE UNLOGGED SEQUENCE useq;
SELECT max(nextval('useq')) FROM generate_series(1, 4);
VACUUM (FREEZE) items;
VACUUM (DISABLE_PAGE_SKIPPING) spaced;
SELECT * FROM pg_visibility_map_summary('items');
SELECT blkno, avail FROM pg_freespace('spaced') ORDER BY blkno;
INSERT INTO swaps VALUES (7, 'frozen, clean stop');

--@ restart fast swap

SELECT string_agg(n::text, ' ' ORDER BY n) AS swaps, pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM swaps;
SELECT * FROM control;
SELECT * FROM pg_visibility_map_summary('items');
SELECT blkno, avail FROM pg_freespace('spaced') ORDER BY blkno;
SELECT lp, t_xmin, t_ctid, t_infomask & x'0300'::int = x'0300'::int AS frozen
FROM heap_page_items(get_raw_page('items', 3)) WHERE lp_flags = 1 ORDER BY lp LIMIT 3;
SELECT * FROM digest();
SELECT * FROM checks();
SELECT i.q, i.n, i.s, (i.n, i.s) = (s.n, s.s) AS same
FROM answers('index') i JOIN answers('seq') s USING (q) ORDER BY q;
SELECT nextval('useq'), nextval('tickets');
-- clear some visibility-map bits, fill the unlogged table further
UPDATE items SET grade = 0 WHERE id IN (2, 2500, 6999);
INSERT INTO ul SELECT g, 'ul ' || g FROM generate_series(2001, 2500) g;
INSERT INTO swaps VALUES (8, 'crash resets the unlogged table');

--@ restart immediate swap

SELECT string_agg(n::text, ' ' ORDER BY n) AS swaps, pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM swaps;
SELECT * FROM control;
SELECT * FROM pg_visibility_map_summary('items');
SELECT blkno, all_visible, all_frozen FROM pg_visibility_map('items') WHERE NOT all_frozen ORDER BY blkno;
SELECT count(*) FROM ul;
SELECT blkno, avail FROM pg_freespace('spaced') ORDER BY blkno;
SELECT nextval('useq'), nextval('tickets');
SELECT * FROM digest();
SELECT * FROM checks();
INSERT INTO ul SELECT g, 'ul again ' || g FROM generate_series(1, 300) g;
SELECT i.q, i.n, i.s, (i.n, i.s) = (s.n, s.s) AS same
FROM answers('index') i JOIN answers('seq') s USING (q) ORDER BY q;
-- the last writes, then a sorted rebuild of the GiST index
INSERT INTO items (id, code, tags, pt, span, seq_no, body)
SELECT g, 'C' || g % 50, ARRAY['t' || g % 7, 'last'], point(g % 101, (g * 7) % 103),
       int4range(g % 1000, g % 1000 + 2), g, 'last'
FROM generate_series(7601, 8000) g;
REINDEX INDEX items_pt_gist;
--@ session d2 dbname=db2
INSERT INTO notes SELECT g, 'late note ' || g, 'tag' || g % 9 FROM generate_series(1501, 1700) g;
--@ session main
INSERT INTO swaps VALUES (9, 'clean stop, last hand-over');

--@ restart fast swap

SELECT string_agg(n::text, ' ' ORDER BY n) AS swaps, pg_snapshot_xmax(pg_current_snapshot()) AS next_xid FROM swaps;
SELECT * FROM control;
SELECT pg_control_version, catalog_version_no FROM pg_control_system();
SELECT catalog_check();
SELECT * FROM digest();
SELECT * FROM checks();
SELECT i.q, i.n, i.s, i.scans, (i.n, i.s) = (s.n, s.s) AS same
FROM answers('index') i JOIN answers('seq') s USING (q) ORDER BY q;
SELECT pg_relation_size('items_pt_gist') / 8192 AS gist_pages;
SELECT id, length(body), md5(body) FROM docs ORDER BY id;
SELECT id, who, pg_xact_status(xmin::text::xid8) FROM ledger ORDER BY id;
--@ session d2 dbname=db2
SELECT count(*), sum(hashtext(n::text)) FROM notes n;
SELECT bt_index_parent_check('notes_pkey', true, true);
