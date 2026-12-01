-- Without index scans one statement here takes longer than a step may.
--@ not under noindex
-- Volume: tables of a few hundred thousand rows and values of megabytes.
-- The data is computed (generate_series, md5, and random() after setseed),
-- loaded, indexed in every way, and analyzed with a sample that covers each
-- table whole.  Then the executor is made to work at size: sorts, hash joins
-- and hash aggregates that spill to disk, merge joins, incremental sort,
-- memoize; parallel plans, each run again without workers to show that the
-- answer does not depend on them; deep B-trees, BRIN, hash and GIN indexes.
-- Large values go to TOAST compressed with pglz and lz4 and stored
-- uncompressed.  Then a large share of the rows is updated and deleted, and
-- the table is vacuumed, rewritten, clustered, reindexed, copied out to a
-- file and back.  After every stage the sizes on disk are looked at and a
-- fingerprint over the whole table proves the data is what it should be.
--
-- Two things keep the answers the same from run to run.  Synchronized
-- sequential scans are off: a scan of a table larger than a quarter of
-- shared_buffers starts where the last one was, and where a parallel scan
-- last reported its position depends on its workers' timing.  And ANALYZE
-- runs with a statistics target high enough (300 rows per unit) that its
-- sample is the whole table, so the statistics, and the plans, are exact.

SET synchronize_seqscans = off;
CREATE EXTENSION pageinspect;
CREATE EXTENSION pgstattuple;
CREATE EXTENSION pg_visibility;
CREATE EXTENSION amcheck;
SELECT setseed(0.4242);

-- ---------------------------------------------------------------------------
-- Load.

CREATE TABLE events (
    id      bigint NOT NULL,
    grp     int NOT NULL,
    cat     int NOT NULL,
    score   int NOT NULL,
    amount  numeric(12,2) NOT NULL,
    ts      timestamp NOT NULL,
    tag     text NOT NULL,
    flags   int[] NOT NULL,
    note    text
);

INSERT INTO events
SELECT g, (g % 97)::int, (g * 7919 % 1000)::int, (random() * 1000)::int,
       (g * 37 % 100000) / 100.0,
       timestamp '2025-01-01' + g * interval '1 minute',
       md5(g::text),
       ARRAY[(g % 13)::int, 100 + (g % 17)::int, 200 + (g % 7)::int],
       CASE WHEN g % 10 = 0 THEN NULL
            ELSE repeat(chr(97 + (g % 26)::int), 1 + (g % 40)::int) END
FROM generate_series(1::bigint, 400000) g;

CREATE TABLE lines (
    id       bigint NOT NULL,
    event_id bigint NOT NULL,
    qty      int NOT NULL,
    price    numeric(10,2) NOT NULL,
    sku      text NOT NULL
);

INSERT INTO lines
SELECT g, 1 + (random() * 399999)::bigint, 1 + (g % 50)::int,
       (g * 13 % 5000) / 100.0, 'SKU-' || lpad((g % 5000)::text, 5, '0')
FROM generate_series(1::bigint, 250000) g;

CREATE TABLE dims (id int PRIMARY KEY, name text NOT NULL, region text NOT NULL);
INSERT INTO dims
SELECT i, 'cat-' || i, (ARRAY['north', 'south', 'east', 'west', 'centre'])[1 + i % 5]
FROM generate_series(0, 999) i;

-- Before any VACUUM or ANALYZE the planner has never counted the rows.
SELECT relname, relpages, reltuples, relallvisible
FROM pg_class WHERE relname IN ('events', 'lines', 'dims') ORDER BY relname;

SELECT pg_relation_size('events') AS heap, pg_table_size('events') AS with_toast,
       pg_total_relation_size('events') AS total,
       pg_relation_size('lines') AS lines_heap;

-- The fingerprint of the big table, asked for again after every stage.
CREATE VIEW events_fp AS
SELECT count(*) AS n, sum(id) AS ids, sum(amount) AS amount, sum(score) AS score,
       sum(hashtext(tag)) AS tags, sum(hashtext(note)) AS notes, count(note) AS notes_n,
       sum(array_length(flags, 1) * flags[1] + flags[3]) AS flags,
       min(ts) AS first_ts, max(ts) AS last_ts
FROM events;

SELECT * FROM events_fp;

SELECT count(*), count(DISTINCT event_id), sum(event_id), sum(qty), sum(qty * price),
       sum(hashtext(sku)), min(event_id), max(event_id)
FROM lines;

SELECT grp % 8 AS bucket, count(*), sum(amount), sum(score), min(id), max(id)
FROM events GROUP BY 1 ORDER BY 1;

SELECT width_bucket(score, 0, 1000, 5) AS band, count(*), min(score), max(score)
FROM events GROUP BY 1 ORDER BY 1;

-- ---------------------------------------------------------------------------
-- Indexes, built with parallel workers where the access method can.

SET maintenance_work_mem = '256MB';
SET max_parallel_maintenance_workers = 2;

ALTER TABLE events ADD PRIMARY KEY (id);
CREATE INDEX events_grp_cat ON events (grp, cat);
CREATE INDEX events_cat ON events (cat);
CREATE INDEX events_score ON events (score);
CREATE INDEX events_tag ON events (tag);
-- A key of about a hundred bytes: few entries per page, a deep tree.
CREATE INDEX events_wide ON events ((repeat(tag, 3)));
CREATE INDEX lines_event ON lines (event_id);
CREATE INDEX lines_id ON lines (id);

-- The other access methods are built by one process.  Parallel GIN and BRIN
-- builds count the index tuples their workers wrote, and how the heap was
-- divided between the workers changes that count (pg_class.reltuples of
-- the index) from run to run.  Hash indexes have no parallel build.
SET max_parallel_maintenance_workers = 0;
CREATE INDEX events_tag_hash ON events USING hash (tag);
CREATE INDEX events_flags_gin ON events USING gin (flags);
CREATE INDEX events_ts_brin ON events USING brin (ts) WITH (pages_per_range = 16);

SELECT c.relname, am.amname, c.relpages, c.reltuples, pg_relation_size(c.oid) AS bytes
FROM pg_class c JOIN pg_am am ON am.oid = c.relam
WHERE c.relkind = 'i' AND c.relname ~ '^(events|lines)'
ORDER BY c.relname;

-- How deep the B-trees are.
SELECT 'events_pkey' AS idx, level, fastlevel, root > 0 AS has_root FROM bt_metap('events_pkey')
UNION ALL SELECT 'events_tag', level, fastlevel, root > 0 FROM bt_metap('events_tag')
UNION ALL SELECT 'events_wide', level, fastlevel, root > 0 FROM bt_metap('events_wide')
ORDER BY idx;

SELECT tree_level, index_size, internal_pages, leaf_pages, empty_pages, deleted_pages,
       avg_leaf_density, leaf_fragmentation
FROM pgstatindex('events_wide');

SELECT version, bucket_pages, overflow_pages, bitmap_pages, unused_pages, live_items, dead_items
FROM pgstathashindex('events_tag_hash');

SELECT version, pending_pages, pending_tuples FROM pgstatginindex('events_flags_gin');

SELECT pagesperrange, lastrevmappage FROM brin_metapage_info(get_raw_page('events_ts_brin', 0));

-- Every B-tree is sound, and holds exactly the heap's tuples.
SELECT bt_index_check('events_pkey', true), bt_index_check('events_wide', true),
       bt_index_parent_check('events_grp_cat', true);

-- ---------------------------------------------------------------------------
-- Statistics over the whole table: 1400 x 300 = 420,000 rows of sample.

SET default_statistics_target = 1400;
ANALYZE events, lines, dims;
RESET default_statistics_target;

SELECT relname, relpages, reltuples, relallvisible
FROM pg_class WHERE relname IN ('events', 'lines', 'dims') ORDER BY relname;

SELECT attname, null_frac, avg_width, n_distinct, round(correlation::numeric, 6) AS correlation
FROM pg_stats WHERE tablename = 'events' ORDER BY attname;

SELECT attname, n_distinct, array_length(most_common_vals::text::text[], 1) AS mcvs,
       array_length(histogram_bounds::text::text[], 1) AS bounds
FROM pg_stats WHERE tablename = 'lines' ORDER BY attname;

-- ---------------------------------------------------------------------------
-- Spilling to disk.  No parallel workers here, so that EXPLAIN ANALYZE's
-- counts are the counts of one process.

SET max_parallel_workers_per_gather = 0;
SET work_mem = '64kB';

-- A sort far larger than work_mem (no index has this order), under a window
-- function.
EXPLAIN (ANALYZE, TIMING OFF, SUMMARY OFF, BUFFERS OFF, COSTS OFF)
SELECT sum(rn * (hashtext(tag) % 1000)) FROM (
    SELECT tag, row_number() OVER (ORDER BY reverse(tag)) AS rn FROM events) s;

SELECT sum(rn * (hashtext(tag) % 1000)) FROM (
    SELECT tag, row_number() OVER (ORDER BY reverse(tag)) AS rn FROM events) s;

-- The same sort in memory gives the same answer.
SET work_mem = '256MB';
SELECT sum(rn * (hashtext(tag) % 1000)) FROM (
    SELECT tag, row_number() OVER (ORDER BY reverse(tag)) AS rn FROM events) s;
SET work_mem = '64kB';

-- A slice from the middle of the sorted table.
SELECT id, tag, note FROM events ORDER BY note DESC NULLS LAST, tag OFFSET 200000 LIMIT 5;

-- A hash join in many batches.
SET enable_mergejoin = off;
SET enable_nestloop = off;
EXPLAIN (ANALYZE, TIMING OFF, SUMMARY OFF, BUFFERS OFF, COSTS OFF)
SELECT count(*), sum(l.qty * e.amount), sum(hashtext(e.tag || l.sku))
FROM lines l JOIN events e ON e.id = l.event_id;

SELECT count(*), sum(l.qty * e.amount), sum(hashtext(e.tag || l.sku))
FROM lines l JOIN events e ON e.id = l.event_id;

-- An anti join through the same hash: events no line refers to.
SELECT count(*), sum(e.id) FROM events e
WHERE NOT EXISTS (SELECT FROM lines l WHERE l.event_id = e.id);

-- A hash aggregate with 400,000 groups, partitioned to disk.
SET enable_sort = off;
EXPLAIN (ANALYZE, TIMING OFF, SUMMARY OFF, BUFFERS OFF, COSTS OFF)
SELECT count(*), sum(c), max(c) FROM (
    SELECT reverse(tag), count(*) AS c FROM events GROUP BY 1) s;

SELECT count(*), sum(c), max(c), sum(hashtext(r)) FROM (
    SELECT reverse(tag) AS r, count(*) AS c FROM events GROUP BY 1) s;

SELECT count(*), sum(n), max(n) FROM (
    SELECT event_id, count(*) AS n FROM lines GROUP BY event_id) s;
RESET enable_sort;

-- A merge join of two index scans.
SET enable_hashjoin = off;
RESET enable_mergejoin;
EXPLAIN (COSTS OFF)
SELECT count(*), sum(l.qty * e.amount) FROM lines l JOIN events e ON e.id = l.event_id;

SELECT count(*), sum(l.qty * e.amount) FROM lines l JOIN events e ON e.id = l.event_id;
RESET enable_hashjoin;
RESET enable_nestloop;

-- Incremental sort on top of the (grp, cat) index.
EXPLAIN (ANALYZE, TIMING OFF, SUMMARY OFF, BUFFERS OFF, COSTS OFF)
SELECT grp, cat, id, amount FROM events ORDER BY grp, cat, id DESC LIMIT 2000;

SELECT grp, cat, id, amount FROM events ORDER BY grp, cat, id DESC LIMIT 8;

SELECT sum(id * rn) FROM (
    SELECT id, row_number() OVER () AS rn FROM (
        SELECT id FROM events ORDER BY grp, cat, id DESC LIMIT 20000) a) b;

-- Memoize: twenty thousand lines look up only fifty distinct events.
SET enable_hashjoin = off;
SET enable_mergejoin = off;
EXPLAIN (ANALYZE, TIMING OFF, SUMMARY OFF, BUFFERS OFF, COSTS OFF)
SELECT count(*), sum(e.amount) FROM lines l JOIN events e ON e.id = l.qty WHERE l.id <= 20000;

SELECT count(*), sum(e.amount) FROM lines l JOIN events e ON e.id = l.qty WHERE l.id <= 20000;
RESET enable_hashjoin;
RESET enable_mergejoin;

RESET work_mem;

-- ---------------------------------------------------------------------------
-- Parallel query.  Every query is asked twice: with workers, and with
-- max_parallel_workers_per_gather = 0.

SELECT set_config('parallel_setup_cost', '0', false),
       set_config('parallel_tuple_cost', '0', false),
       set_config('min_parallel_table_scan_size', '0', false),
       set_config('min_parallel_index_scan_size', '0', false),
       set_config('max_parallel_workers_per_gather', '2', false);

-- Partial and finalize aggregates over a parallel sequential scan.
EXPLAIN
SELECT grp % 7 AS g, count(*), sum(amount), sum(score), sum(hashtext(tag))
FROM events GROUP BY 1 ORDER BY 1;

SELECT grp % 7 AS g, count(*), sum(amount), sum(score), sum(hashtext(tag))
FROM events GROUP BY 1 ORDER BY 1;

SELECT * FROM events_fp;

-- Gather Merge: the workers sort their share and the leader merges them.
EXPLAIN (COSTS OFF)
SELECT id, tag, score FROM events WHERE score > 990 ORDER BY tag LIMIT 6;

SELECT id, tag, score FROM events WHERE score > 990 ORDER BY tag LIMIT 6;

-- A parallel hash join: the workers build one shared hash table.
SET enable_mergejoin = off;
EXPLAIN (COSTS OFF)
SELECT d.region, count(*), sum(l.qty * e.amount)
FROM lines l JOIN events e ON e.id = l.event_id JOIN dims d ON d.id = e.cat
GROUP BY d.region ORDER BY d.region;

SELECT d.region, count(*), sum(l.qty * e.amount)
FROM lines l JOIN events e ON e.id = l.event_id JOIN dims d ON d.id = e.cat
GROUP BY d.region ORDER BY d.region;
RESET enable_mergejoin;

-- A parallel bitmap heap scan over BitmapOr and BitmapAnd.
SET enable_seqscan = off;
EXPLAIN (COSTS OFF)
SELECT count(*), sum(amount), sum(id) FROM events
WHERE grp IN (3, 50) OR cat < 7 OR score = 500;

SELECT count(*), sum(amount), sum(id) FROM events
WHERE grp IN (3, 50) OR cat < 7 OR score = 500;

EXPLAIN (COSTS OFF)
SELECT count(*), sum(amount), sum(id) FROM events
WHERE cat BETWEEN 100 AND 300 AND score BETWEEN 400 AND 450;

SELECT count(*), sum(amount), sum(id) FROM events
WHERE cat BETWEEN 100 AND 300 AND score BETWEEN 400 AND 450;

-- A parallel index scan.
SET enable_bitmapscan = off;
EXPLAIN (COSTS OFF)
SELECT count(*), sum(amount), sum(score) FROM events WHERE id BETWEEN 50000 AND 350000;

SELECT count(*), sum(amount), sum(score) FROM events WHERE id BETWEEN 50000 AND 350000;
RESET enable_bitmapscan;
RESET enable_seqscan;

-- The same questions without workers.
SET max_parallel_workers_per_gather = 0;

EXPLAIN (COSTS OFF)
SELECT grp % 7 AS g, count(*), sum(amount), sum(score), sum(hashtext(tag))
FROM events GROUP BY 1 ORDER BY 1;

SELECT grp % 7 AS g, count(*), sum(amount), sum(score), sum(hashtext(tag))
FROM events GROUP BY 1 ORDER BY 1;

SELECT id, tag, score FROM events WHERE score > 990 ORDER BY tag LIMIT 6;

SELECT d.region, count(*), sum(l.qty * e.amount)
FROM lines l JOIN events e ON e.id = l.event_id JOIN dims d ON d.id = e.cat
GROUP BY d.region ORDER BY d.region;

SELECT count(*), sum(amount), sum(id) FROM events
WHERE grp IN (3, 50) OR cat < 7 OR score = 500;

SELECT count(*), sum(amount), sum(id) FROM events
WHERE cat BETWEEN 100 AND 300 AND score BETWEEN 400 AND 450;

SELECT count(*), sum(amount), sum(score) FROM events WHERE id BETWEEN 50000 AND 350000;

-- ---------------------------------------------------------------------------
-- The other index types at work (one process again).

-- Hash.
EXPLAIN (COSTS OFF) SELECT id, grp FROM events WHERE tag = md5('123456');
SELECT id, grp FROM events WHERE tag = md5('123456');

-- GIN over the arrays.
EXPLAIN (COSTS OFF) SELECT count(*) FROM events WHERE flags @> ARRAY[5, 110];
SELECT count(*), sum(id) FROM events WHERE flags @> ARRAY[5, 110];
SELECT count(*), sum(id) FROM events WHERE flags && ARRAY[12, 216];

-- BRIN on the timestamp, which follows the physical order.
EXPLAIN (ANALYZE, TIMING OFF, SUMMARY OFF, BUFFERS OFF, COSTS OFF)
SELECT count(*), sum(amount) FROM events
WHERE ts >= '2025-03-01' AND ts < '2025-03-02';

SELECT count(*), sum(amount) FROM events
WHERE ts >= '2025-03-01' AND ts < '2025-03-02';

-- ---------------------------------------------------------------------------
-- VACUUM: the visibility map fills, and index-only scans skip the heap.

VACUUM events, lines;

SELECT relname, relpages, reltuples, relallvisible, relallfrozen
FROM pg_class WHERE relname IN ('events', 'lines') ORDER BY relname;

SELECT all_visible, all_frozen FROM pg_visibility_map_summary('events');

EXPLAIN (ANALYZE, TIMING OFF, SUMMARY OFF, BUFFERS OFF, COSTS OFF)
SELECT count(*), sum(id) FROM events WHERE id > 100000;

SET max_parallel_workers_per_gather = 2;
SET enable_seqscan = off;
SET enable_bitmapscan = off;
EXPLAIN (COSTS OFF) SELECT count(*), sum(id) FROM events WHERE id > 100000;
SELECT count(*), sum(id) FROM events WHERE id > 100000;
SET max_parallel_workers_per_gather = 0;
SELECT count(*), sum(id) FROM events WHERE id > 100000;
RESET enable_seqscan;
RESET enable_bitmapscan;

-- ---------------------------------------------------------------------------
-- Large values in TOAST.

CREATE TABLE docs (id int PRIMARY KEY, kind text NOT NULL, body text, raw bytea);

-- Built with lz4, the server compresses with it unless told otherwise.
SHOW default_toast_compression;

-- Compressible text with pglz, text that compresses with neither method
-- (hex digits), and random bytes.
SET default_toast_compression = 'pglz';
INSERT INTO docs VALUES
    (1, 'lorem', repeat('lorem ipsum dolor sit amet, ', 40000), NULL),
    (2, 'hex', (SELECT string_agg(md5(i::text || 'x'), '' ORDER BY i)
                FROM generate_series(1, 8000) i), NULL),
    (3, 'bytes', NULL, (SELECT decode(string_agg(md5(random()::text), '' ORDER BY i), 'hex')
                        FROM generate_series(1, 20000) i));

SELECT id, kind, length(body) AS chars, octet_length(raw) AS bytes,
       pg_column_size(body) AS body_stored, pg_column_size(raw) AS raw_stored,
       pg_column_compression(body) AS body_c, pg_column_compression(raw) AS raw_c,
       md5(body) AS body_md5, md5(raw) AS raw_md5
FROM docs ORDER BY id;

SELECT pg_relation_size('docs') AS heap,
       pg_relation_size((SELECT reltoastrelid FROM pg_class WHERE relname = 'docs')) AS toast,
       pg_table_size('docs') AS table_size;

-- Slices come out of the middle without the whole value.
SELECT substr(body, 600001, 28), substr(body, 1119990) FROM docs WHERE id = 1;
SELECT substr(body, 131071, 10), substr(raw, 300000, 8) FROM docs WHERE id IN (2, 3) ORDER BY id;

-- Back to lz4 for new values.
RESET default_toast_compression;
INSERT INTO docs VALUES
    (4, 'lorem-lz4', repeat('lorem ipsum dolor sit amet, ', 40000), NULL),
    (5, 'numbers', (SELECT string_agg(i::text, ',' ORDER BY i) FROM generate_series(1, 300000) i), NULL);

-- A column with its own compression method, and one stored uncompressed.
ALTER TABLE docs ALTER COLUMN raw SET COMPRESSION lz4;
ALTER TABLE docs ADD COLUMN plain text;
ALTER TABLE docs ALTER COLUMN plain SET STORAGE EXTERNAL;
INSERT INTO docs VALUES
    (6, 'external', NULL, decode(repeat('00ff', 150000), 'hex'),
     repeat('external storage, ', 20000));

SELECT id, kind, length(body) AS chars, octet_length(raw) AS bytes, length(plain) AS plain_chars,
       pg_column_size(body) AS body_stored, pg_column_size(raw) AS raw_stored,
       pg_column_size(plain) AS plain_stored,
       pg_column_compression(body) AS body_c, pg_column_compression(raw) AS raw_c,
       pg_column_compression(plain) AS plain_c
FROM docs ORDER BY id;

SELECT attname, attstorage, attcompression FROM pg_attribute
WHERE attrelid = 'docs'::regclass AND attnum > 0 ORDER BY attnum;

SELECT tuple_count, tuple_len, dead_tuple_count
FROM pgstattuple((SELECT reltoastrelid FROM pg_class WHERE relname = 'docs'));

SELECT substr(body, 999990, 20) FROM docs WHERE id = 5;
SELECT substr(plain, 199990, 30) FROM docs WHERE id = 6;

-- An update of a small column keeps the TOASTed values where they are; an
-- update of the value writes a new one and leaves the old one dead.
UPDATE docs SET kind = kind || '!' WHERE id = 1;
SELECT tuple_count, dead_tuple_count
FROM pgstattuple((SELECT reltoastrelid FROM pg_class WHERE relname = 'docs'));

UPDATE docs SET body = body || 'the end' WHERE id = 2;
SELECT tuple_count, dead_tuple_count
FROM pgstattuple((SELECT reltoastrelid FROM pg_class WHERE relname = 'docs'));

SELECT id, length(body), md5(body), pg_column_size(body) FROM docs WHERE id IN (1, 2) ORDER BY id;

SELECT pg_relation_size('docs') AS heap,
       pg_relation_size((SELECT reltoastrelid FROM pg_class WHERE relname = 'docs')) AS toast;

-- VACUUM FULL rewrites the TOAST table but does not recompress.
VACUUM FULL docs;
SELECT id, pg_column_compression(body) AS body_c, pg_column_compression(raw) AS raw_c,
       pg_column_size(body) AS body_stored, pg_column_size(raw) AS raw_stored,
       md5(body) AS body_md5, md5(raw) AS raw_md5
FROM docs ORDER BY id;

SELECT pg_relation_size('docs') AS heap,
       pg_relation_size((SELECT reltoastrelid FROM pg_class WHERE relname = 'docs')) AS toast,
       pg_table_size('docs') AS table_size, pg_total_relation_size('docs') AS total;

-- ---------------------------------------------------------------------------
-- Bulk UPDATE: three rows in ten.

SELECT pg_relation_size('events') AS heap, pg_indexes_size('events') AS indexes;

UPDATE events SET amount = amount + 1, note = upper(note) WHERE id % 10 < 3;

SELECT pg_relation_size('events') AS heap, pg_indexes_size('events') AS indexes;

SELECT tuple_count, dead_tuple_count, round(dead_tuple_percent) AS dead_pct
FROM pgstattuple('events');

SELECT * FROM events_fp;

-- Bulk DELETE: a quarter of the groups, and the lines of the deleted events.
DELETE FROM events WHERE grp < 25;
DELETE FROM lines l WHERE NOT EXISTS (SELECT FROM events e WHERE e.id = l.event_id);

SELECT * FROM events_fp;
SELECT count(*), sum(event_id), sum(qty * price) FROM lines;

VACUUM events, lines;

SELECT relname, relpages, reltuples, relallvisible
FROM pg_class WHERE relname IN ('events', 'lines') ORDER BY relname;

SELECT tuple_count, dead_tuple_count, round(free_percent) AS free_pct
FROM pgstattuple('events');

SELECT pg_relation_size('events') AS heap, pg_indexes_size('events') AS indexes;

SELECT tree_level, leaf_pages, deleted_pages, empty_pages FROM pgstatindex('events_wide');

-- Rows put into the free space VACUUM found.
INSERT INTO events
SELECT g, (g % 97)::int, (g * 7919 % 1000)::int, (random() * 1000)::int,
       (g * 37 % 100000) / 100.0,
       timestamp '2025-01-01' + g * interval '1 minute',
       md5(g::text), ARRAY[(g % 13)::int, 100, 200], 'refill'
FROM generate_series(400001::bigint, 410000) g;

SELECT pg_relation_size('events') AS heap;
SELECT min(ctid), max(ctid), count(*) FROM events WHERE id > 400000;
SELECT * FROM events_fp;

-- ---------------------------------------------------------------------------
-- VACUUM FULL, CLUSTER, REINDEX.

VACUUM FULL events;

SELECT relname, relpages, reltuples
FROM pg_class WHERE relname = 'events';
SELECT pg_relation_size('events') AS heap, pg_indexes_size('events') AS indexes;
SELECT * FROM events_fp;

CLUSTER events USING events_grp_cat;

SELECT pg_relation_size('events') AS heap, pg_indexes_size('events') AS indexes;
SELECT id, grp, cat FROM events ORDER BY ctid LIMIT 5;
SELECT * FROM events_fp;

-- The timestamp no longer follows the physical order, and BRIN shows it.
EXPLAIN (ANALYZE, TIMING OFF, SUMMARY OFF, BUFFERS OFF, COSTS OFF)
SELECT count(*), sum(amount) FROM events
WHERE ts >= '2025-03-01' AND ts < '2025-03-02';

SELECT count(*), sum(amount) FROM events
WHERE ts >= '2025-03-01' AND ts < '2025-03-02';

SELECT c.relname, pg_relation_size(c.oid) AS bytes
FROM pg_class c WHERE c.relkind = 'i' AND c.relname ~ '^events' ORDER BY c.relname;

REINDEX TABLE events;
-- And the deepest B-tree once more, by three processes.
SET max_parallel_maintenance_workers = 2;
REINDEX INDEX events_wide;
SET max_parallel_maintenance_workers = 0;

SELECT c.relname, pg_relation_size(c.oid) AS bytes
FROM pg_class c WHERE c.relkind = 'i' AND c.relname ~ '^events' ORDER BY c.relname;

SELECT bt_index_check('events_pkey', true), bt_index_check('events_wide', true),
       bt_index_parent_check('events_tag', true);

SELECT tree_level, internal_pages, leaf_pages, avg_leaf_density FROM pgstatindex('events_wide');

-- ---------------------------------------------------------------------------
-- COPY out to a file and back in.

COPY events TO '@RUN@/events.txt';
COPY (SELECT * FROM events ORDER BY id) TO '@RUN@/events.bin' (FORMAT binary);
SELECT (pg_stat_file('@RUN@/events.txt')).size AS text_bytes,
       (pg_stat_file('@RUN@/events.bin')).size AS binary_bytes;

CREATE TABLE events_back (LIKE events INCLUDING ALL);
COPY events_back FROM '@RUN@/events.txt';
SELECT count(*), sum(id), sum(amount), sum(hashtext(tag)), sum(hashtext(note)) FROM events_back;

-- Row for row the same, with a spilling hash set operation.
SET work_mem = '64kB';
SELECT count(*) FROM (SELECT * FROM events EXCEPT ALL SELECT * FROM events_back) d;
RESET work_mem;

TRUNCATE events_back;
COPY events_back FROM '@RUN@/events.bin' (FORMAT binary);
SELECT count(*), sum(id), sum(amount), sum(hashtext(tag)), sum(hashtext(note)) FROM events_back;
SELECT id, ctid FROM events_back ORDER BY ctid LIMIT 3;

SELECT pg_relation_size('events_back') AS heap, pg_indexes_size('events_back') AS indexes;

-- The last word on the big table.
SELECT * FROM events_fp;
SELECT grp % 8 AS bucket, count(*), sum(amount), sum(score), min(id), max(id)
FROM events GROUP BY 1 ORDER BY 1;
