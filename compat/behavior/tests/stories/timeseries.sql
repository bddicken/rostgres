-- A metrics store: forty sensors at five sites report a reading an hour.
--
-- Readings live in a table partitioned by month, with March sub-partitioned
-- by a hash of the device and a default partition for what fits nowhere
-- else.  The months are created ahead and loaded with INSERT and COPY.  Rows
-- that arrive late (and early) land in the default partition, block the
-- creation of their proper partition, and are moved when it is made.  Then
-- the reads of a metrics application: pruning at plan time and at run time,
-- partition-wise aggregates and joins, time buckets in several zones, gap
-- filling, moving windows, percentiles, the latest reading per device.  Old
-- months are rolled up (INSERT ... ON CONFLICT, MERGE, a materialized view
-- refreshed concurrently), archived into arrays, detached (plainly and
-- concurrently) and dropped, and the sizes looked at before and after.  The
-- schema changes under the data: a column added on the parent, two months
-- merged into one partition by detaching and re-attaching.
--
-- ANALYZE samples 300 rows per unit of statistics target; with the target
-- at 1000 every analyze here reads every row, so the statistics, and the
-- plans that follow from them, are the same on every run.
SET default_statistics_target = 1000;

------------------------------------------------------------------------------
-- The fleet and the readings table.
------------------------------------------------------------------------------

CREATE TABLE sites (
    site text PRIMARY KEY,
    tz   text NOT NULL
);
INSERT INTO sites VALUES
    ('ams', 'Europe/Amsterdam'), ('nyc', 'America/New_York'),
    ('tyo', 'Asia/Tokyo'), ('syd', 'Australia/Sydney'), ('utc', 'UTC');

CREATE TABLE devices (
    device_id int PRIMARY KEY,
    site      text NOT NULL REFERENCES sites,
    kind      text NOT NULL CHECK (kind IN ('temp', 'power', 'flow')),
    installed timestamptz NOT NULL
);
INSERT INTO devices
SELECT d, (ARRAY['ams', 'nyc', 'tyo', 'syd', 'utc'])[1 + d % 5],
       (ARRAY['temp', 'power', 'flow'])[1 + d % 3],
       timestamptz '2024-12-01 00:00+00' + d * interval '6 hours'
FROM generate_series(1, 40) d;

SELECT site, count(*), string_agg(device_id::text, ',' ORDER BY device_id) AS devices,
       count(*) FILTER (WHERE kind = 'temp') AS temp
FROM devices GROUP BY site ORDER BY site;

-- Reading h (hours since the first of January) of device d: the time is
-- offset by ten minutes per device, the value has a daily curve, some
-- noise, and now and then a spike of +100.
CREATE FUNCTION reading_ts(d int, h int) RETURNS timestamptz
    LANGUAGE sql IMMUTABLE
    RETURN timestamptz '2025-01-01 00:00+00' + h * interval '1 hour' + (d % 6) * interval '10 minutes';
CREATE FUNCTION reading_value(d int, h int) RETURNS numeric
    LANGUAGE sql IMMUTABLE
    RETURN round(20 + (d % 7) * 3 + ((h % 24) * (24 - h % 24)) / 12.0
                 + ((d * 7919 + h * 104729) % 1000) / 100.0
                 + CASE WHEN (d * 31 + h) % 997 = 0 THEN 100 ELSE 0 END, 2);

SELECT h, reading_ts(5, h), reading_value(5, h), reading_value(6, h)
FROM generate_series(0, 4) h ORDER BY h;

CREATE TABLE readings (
    id        bigint GENERATED ALWAYS AS IDENTITY,
    device_id int NOT NULL,
    ts        timestamptz NOT NULL,
    value     numeric(8,2) NOT NULL CHECK (value >= 0),
    quality   smallint NOT NULL DEFAULT 0 CHECK (quality BETWEEN 0 AND 3),
    value_m   numeric GENERATED ALWAYS AS (value * 1000) STORED,
    spike     boolean GENERATED ALWAYS AS (value >= 100),
    PRIMARY KEY (device_id, ts)
) PARTITION BY RANGE (ts);

-- Months created ahead; March is big enough to be split by device.
CREATE TABLE readings_2025_01 PARTITION OF readings FOR VALUES FROM ('2025-01-01') TO ('2025-02-01');
CREATE TABLE readings_2025_02 PARTITION OF readings FOR VALUES FROM ('2025-02-01') TO ('2025-03-01');
CREATE TABLE readings_2025_03 PARTITION OF readings FOR VALUES FROM ('2025-03-01') TO ('2025-04-01')
    PARTITION BY HASH (device_id);
CREATE TABLE readings_2025_03_h0 PARTITION OF readings_2025_03 FOR VALUES WITH (MODULUS 4, REMAINDER 0);
CREATE TABLE readings_2025_03_h1 PARTITION OF readings_2025_03 FOR VALUES WITH (MODULUS 4, REMAINDER 1);
CREATE TABLE readings_2025_03_h2 PARTITION OF readings_2025_03 FOR VALUES WITH (MODULUS 4, REMAINDER 2);
--@ error 42P17
CREATE TABLE readings_2025_03_bad PARTITION OF readings_2025_03 FOR VALUES WITH (MODULUS 8, REMAINDER 2);
CREATE TABLE readings_2025_03_h3 PARTITION OF readings_2025_03 FOR VALUES WITH (MODULUS 4, REMAINDER 3);
CREATE TABLE readings_2025_04 PARTITION OF readings FOR VALUES FROM ('2025-04-01') TO ('2025-05-01');
CREATE TABLE readings_2025_05 PARTITION OF readings FOR VALUES FROM ('2025-05-01') TO ('2025-06-01');
CREATE TABLE readings_default PARTITION OF readings DEFAULT;

--@ error 42P17
CREATE TABLE readings_overlap PARTITION OF readings FOR VALUES FROM ('2025-01-15') TO ('2025-02-15');
--@ error 42P17
CREATE TABLE readings_empty PARTITION OF readings FOR VALUES FROM ('2025-03-01') TO ('2025-03-01');
--@ error 42P17
CREATE TABLE readings_default2 PARTITION OF readings DEFAULT;
-- A unique constraint on a partitioned table must include the partition key.
--@ error 0A000
ALTER TABLE readings ADD CONSTRAINT readings_id_key UNIQUE (id);
-- Nor (id, ts): March is partitioned by device as well.
--@ error 0A000
ALTER TABLE readings ADD CONSTRAINT readings_id_ts_key UNIQUE (id, ts);
ALTER TABLE readings ADD CONSTRAINT readings_id_key UNIQUE (id, ts, device_id);

SELECT t.relid, t.parentrelid, t.isleaf, t.level, c.relkind,
       pg_get_expr(c.relpartbound, c.oid) AS bound
FROM pg_partition_tree('readings') t JOIN pg_class c ON c.oid = t.relid
ORDER BY t.level, t.relid::text;

SELECT pg_get_partkeydef('readings'::regclass), pg_get_partkeydef('readings_2025_03'::regclass),
       pg_partition_root('readings_2025_03_h2'),
       (SELECT array_agg(relid) FROM pg_partition_ancestors('readings_2025_03_h2'));

------------------------------------------------------------------------------
-- Loading four months.
------------------------------------------------------------------------------

-- January and February by INSERT ... SELECT.  Device 7 was offline for six
-- hours in February, device 13 for a hundred and one in March.
INSERT INTO readings (device_id, ts, value, quality)
SELECT d, reading_ts(d, h), reading_value(d, h), CASE WHEN (d + h) % 211 = 0 THEN 2 ELSE 0 END
FROM generate_series(0, 743) h, generate_series(1, 40) d
ORDER BY h, d;

INSERT INTO readings (device_id, ts, value, quality)
SELECT d, reading_ts(d, h), reading_value(d, h), CASE WHEN (d + h) % 211 = 0 THEN 2 ELSE 0 END
FROM generate_series(744, 1415) h, generate_series(1, 40) d
WHERE NOT (d = 7 AND h BETWEEN 1000 AND 1005)
ORDER BY h, d;

-- March arrives as a file.
COPY (SELECT d, reading_ts(d, h), reading_value(d, h), CASE WHEN (d + h) % 211 = 0 THEN 2 ELSE 0 END
      FROM generate_series(1416, 2159) h, generate_series(1, 40) d
      WHERE NOT (d = 13 AND h BETWEEN 2000 AND 2100)
      ORDER BY h, d)
TO '@RUN@/march.csv' (FORMAT csv, HEADER);
COPY readings (device_id, ts, value, quality) FROM '@RUN@/march.csv' (FORMAT csv, HEADER true);

-- April is written straight into its partition, which shares the parent's
-- identity sequence.
INSERT INTO readings_2025_04 (device_id, ts, value, quality)
SELECT d, reading_ts(d, h), reading_value(d, h), CASE WHEN (d + h) % 211 = 0 THEN 2 ELSE 0 END
FROM generate_series(2160, 2879) h, generate_series(1, 40) d
ORDER BY h, d;
--@ error 23514
INSERT INTO readings_2025_04 (device_id, ts, value) VALUES (1, '2025-05-01 00:00+00', 1);
--@ error 428C9
INSERT INTO readings (id, device_id, ts, value) VALUES (1, 1, '2025-04-15 00:05+00', 1);
--@ error 23505
INSERT INTO readings (device_id, ts, value) VALUES (1, '2025-04-15 00:10+00', 1);
--@ error 23514
INSERT INTO readings (device_id, ts, value) VALUES (1, '2025-04-15 00:15+00', -1);
--@ error 22003
INSERT INTO readings (device_id, ts, value) VALUES (1, '2025-04-15 00:15+00', 1234567);
--@ error 428C9
INSERT INTO readings (device_id, ts, value, value_m) VALUES (1, '2025-04-15 00:15+00', 1, 1000);

SELECT tableoid::regclass AS part, count(*), min(ts), max(ts), min(id), max(id),
       sum(value), count(*) FILTER (WHERE spike) AS spikes, count(*) FILTER (WHERE quality > 0) AS flagged
FROM readings GROUP BY tableoid ORDER BY min(ts), 1;

SELECT pg_get_serial_sequence('readings', 'id') AS seq,
       (SELECT last_value FROM readings_id_seq) AS last_value,
       (SELECT count(*) FROM readings) AS rows;

-- The generated columns, stored and virtual.
SELECT id, device_id, ts, value, value_m, spike, quality
FROM readings WHERE device_id = 31 AND ts >= '2025-01-01 00:00+00' AND ts < '2025-01-01 03:00+00'
   OR (device_id, ts) IN (SELECT device_id, ts FROM readings WHERE spike ORDER BY ts, device_id LIMIT 3)
ORDER BY ts, device_id;

-- Spikes become alerts.  The alerts table is partitioned like readings,
-- and its rows point at the reading that raised them.
CREATE TABLE alerts (
    alert_id  int GENERATED BY DEFAULT AS IDENTITY,
    device_id int NOT NULL,
    ts        timestamptz NOT NULL,
    level     text NOT NULL CHECK (level IN ('warn', 'crit')),
    PRIMARY KEY (alert_id, ts),
    FOREIGN KEY (device_id, ts) REFERENCES readings ON DELETE CASCADE
) PARTITION BY RANGE (ts);
CREATE TABLE alerts_2025_01 PARTITION OF alerts FOR VALUES FROM ('2025-01-01') TO ('2025-02-01');
CREATE TABLE alerts_2025_02 PARTITION OF alerts FOR VALUES FROM ('2025-02-01') TO ('2025-03-01');
CREATE TABLE alerts_2025_03 PARTITION OF alerts FOR VALUES FROM ('2025-03-01') TO ('2025-04-01');
CREATE TABLE alerts_2025_04 PARTITION OF alerts FOR VALUES FROM ('2025-04-01') TO ('2025-05-01');

INSERT INTO alerts (device_id, ts, level)
SELECT device_id, ts, CASE WHEN value >= 140 THEN 'crit' ELSE 'warn' END
FROM readings WHERE spike ORDER BY ts, device_id;
--@ error 23503
INSERT INTO alerts (device_id, ts, level) VALUES (1, '2025-01-01 00:20+00', 'warn');

SELECT tableoid::regclass, level, count(*), min(alert_id), max(alert_id)
FROM alerts GROUP BY 1, 2 ORDER BY 1, 2;

-- The readings refer to their devices; checked once, after the load.
ALTER TABLE readings ADD CONSTRAINT readings_device_fk FOREIGN KEY (device_id) REFERENCES devices;
--@ error 23503
INSERT INTO readings (device_id, ts, value) VALUES (41, '2025-04-15 00:15+00', 1);

SELECT conname, conrelid::regclass, confrelid::regclass, contype, conparentid <> 0 AS inherited
FROM pg_constraint
WHERE contype IN ('f', 'p', 'u') AND (conrelid::regclass::text LIKE 'readings%' OR conrelid::regclass::text LIKE 'alerts%')
ORDER BY conrelid::regclass::text, conname, confrelid::regclass::text;

ANALYZE readings;
ANALYZE alerts;
ANALYZE devices;

SELECT c.relname, c.reltuples, c.relpages > 0 AS has_pages
FROM pg_partition_tree('readings') t JOIN pg_class c ON c.oid = t.relid
ORDER BY c.relname;

SELECT attname, null_frac, n_distinct, histogram_bounds IS NOT NULL AS histogram, correlation
FROM pg_stats WHERE tablename = 'readings_2025_02' AND attname IN ('device_id', 'quality', 'value')
ORDER BY attname;
SELECT attname, inherited, n_distinct, most_common_vals::text
FROM pg_stats WHERE tablename = 'readings' AND attname IN ('quality', 'device_id')
ORDER BY attname, inherited;

------------------------------------------------------------------------------
-- Triggers on the parent, for everything that arrives from now on.
------------------------------------------------------------------------------

CREATE TABLE load_log (
    n        serial PRIMARY KEY,
    op       text NOT NULL,
    rows     bigint NOT NULL,
    first_ts timestamptz,
    last_ts  timestamptz
);

-- Readings far above the curve are marked suspect before they are stored.
CREATE FUNCTION readings_flag() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.value > 150 THEN
        NEW.quality := 3;
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER readings_flag BEFORE INSERT OR UPDATE OF value ON readings
    FOR EACH ROW EXECUTE FUNCTION readings_flag();

CREATE FUNCTION readings_log() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO load_log (op, rows, first_ts, last_ts)
    SELECT TG_OP, count(*), min(ts), max(ts) FROM new_rows;
    RETURN NULL;
END $$;
CREATE TRIGGER readings_log AFTER INSERT ON readings
    REFERENCING NEW TABLE AS new_rows
    FOR EACH STATEMENT EXECUTE FUNCTION readings_log();

-- Row movement shows which row triggers fire where.
CREATE FUNCTION readings_trace() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE NOTICE '% % on %: %', TG_WHEN, TG_OP, TG_TABLE_NAME,
        CASE TG_OP WHEN 'DELETE' THEN OLD.ts::text ELSE NEW.ts::text END;
    RETURN CASE TG_OP WHEN 'DELETE' THEN OLD ELSE NEW END;
END $$;
CREATE TRIGGER readings_trace_b BEFORE UPDATE OR DELETE ON readings
    FOR EACH ROW WHEN (OLD.device_id = 40) EXECUTE FUNCTION readings_trace();
CREATE TRIGGER readings_trace_a AFTER UPDATE OR DELETE ON readings
    FOR EACH ROW WHEN (OLD.device_id = 40) EXECUTE FUNCTION readings_trace();

SELECT tgrelid::regclass, tgname, tgparentid <> 0 AS cloned, tgenabled
FROM pg_trigger WHERE NOT tgisinternal AND tgrelid::regclass::text LIKE 'readings%'
ORDER BY tgrelid::regclass::text, tgname;

-- The first ten days of May, in a transaction with a savepoint.
BEGIN;
INSERT INTO readings (device_id, ts, value)
SELECT d, reading_ts(d, h), reading_value(d, h)
FROM generate_series(2880, 3119) h, generate_series(1, 40) d
ORDER BY h, d;
SAVEPOINT more;
INSERT INTO readings (device_id, ts, value) VALUES (2, '2025-05-11 00:20+00', 151);
--@ error 23505
INSERT INTO readings (device_id, ts, value) VALUES (2, '2025-05-11 00:20+00', 152);
ROLLBACK TO SAVEPOINT more;
INSERT INTO readings (device_id, ts, value) VALUES (2, '2025-05-11 00:20+00', 152.5)
    RETURNING id, tableoid::regclass, quality, spike;
COMMIT;

-- Late rows from a device's backlog (December) and early rows from one
-- whose clock runs a month fast (June): both find only the default.
COPY readings (device_id, ts, value, quality) FROM STDIN;
3	2024-12-30 21:30:00+00	31.50	1
3	2024-12-30 22:30:00+00	32.25	1
3	2024-12-30 23:30:00+00	30.75	1
11	2024-12-31 05:50:00+00	28.00	0
11	2024-12-31 06:50:00+00	27.40	0
19	2025-06-02 10:10:00+00	44.10	0
19	2025-06-02 11:10:00+00	44.90	0
19	2025-06-02 12:10:00+00	160.00	0
\.

-- A COPY that breaks a constraint loads nothing.
--@ error 23505
COPY readings (device_id, ts, value) FROM STDIN;
19	2025-06-02 13:10:00+00	45.00
19	2025-06-02 10:10:00+00	44.10
\.

SELECT tableoid::regclass, id, device_id, ts, value, quality, spike
FROM readings_default ORDER BY ts, device_id;
SELECT n, op, rows, first_ts, last_ts FROM load_log ORDER BY n;

------------------------------------------------------------------------------
-- Making room for June: the default partition is in the way.
------------------------------------------------------------------------------

--@ error 23514
CREATE TABLE readings_2025_06 PARTITION OF readings FOR VALUES FROM ('2025-06-01') TO ('2025-07-01');

-- Take the default out, create June, move June's rows over, put the
-- default back.  Attaching a default partition checks that it holds nothing
-- another partition would take.
BEGIN;
ALTER TABLE readings DETACH PARTITION readings_default;
SELECT attname, attidentity, attgenerated, attnotnull FROM pg_attribute
WHERE attrelid = 'readings_default'::regclass AND attnum > 0 ORDER BY attnum;
CREATE TABLE readings_2025_06 PARTITION OF readings FOR VALUES FROM ('2025-06-01') TO ('2025-07-01');
WITH moved AS (
    DELETE FROM readings_default WHERE ts >= '2025-06-01' AND ts < '2025-07-01'
    RETURNING id, device_id, ts, value, quality
)
INSERT INTO readings (id, device_id, ts, value, quality) OVERRIDING SYSTEM VALUE
SELECT * FROM moved ORDER BY ts
RETURNING id, tableoid::regclass, ts, value, quality;
SET LOCAL client_min_messages = debug1;
ALTER TABLE readings ATTACH PARTITION readings_default DEFAULT;
COMMIT;

-- December the other way round: a table made to the parent's shape, filled,
-- given a CHECK that matches its bound, and attached without a scan of it.
CREATE TABLE readings_2024_12 (LIKE readings INCLUDING ALL);
SELECT attname, attidentity, attgenerated FROM pg_attribute
WHERE attrelid = 'readings_2024_12'::regclass AND attnum > 0 ORDER BY attnum;
--@ error 55000
ALTER TABLE readings ATTACH PARTITION readings_2024_12 FOR VALUES FROM ('2024-12-01') TO ('2025-01-01');
ALTER TABLE readings_2024_12 ALTER COLUMN id DROP IDENTITY;
WITH moved AS (
    DELETE FROM readings_default WHERE ts < '2025-01-01'
    RETURNING id, device_id, ts, value, quality
)
INSERT INTO readings_2024_12 (id, device_id, ts, value, quality)
SELECT * FROM moved ORDER BY ts;
-- A row that does not belong is found by the scan.
INSERT INTO readings_2024_12 (id, device_id, ts, value) VALUES (0, 3, '2025-01-01 00:00+00', 1);
SET client_min_messages = debug1;
--@ error 23514
ALTER TABLE readings ATTACH PARTITION readings_2024_12 FOR VALUES FROM ('2024-12-01') TO ('2025-01-01');
DELETE FROM readings_2024_12 WHERE id = 0;
-- Still a scan: nothing says the table holds only December.
BEGIN;
ALTER TABLE readings ATTACH PARTITION readings_2024_12 FOR VALUES FROM ('2024-12-01') TO ('2025-01-01');
ROLLBACK;
ALTER TABLE readings_2024_12 ADD CONSTRAINT readings_2024_12_bound
    CHECK (ts >= '2024-12-01 00:00+00' AND ts < '2025-01-01 00:00+00');
ALTER TABLE readings ATTACH PARTITION readings_2024_12 FOR VALUES FROM ('2024-12-01') TO ('2025-01-01');
RESET client_min_messages;
ALTER TABLE readings_2024_12 DROP CONSTRAINT readings_2024_12_bound;

SELECT tableoid::regclass AS part, count(*), min(id), max(id), min(ts), max(ts)
FROM readings WHERE ts < '2025-01-01' OR ts >= '2025-06-01' OR tableoid = 'readings_default'::regclass
GROUP BY tableoid ORDER BY tableoid::regclass::text;
SELECT count(*) AS left_in_default FROM readings_default;
-- The default may not take a row a partition exists for.
--@ error 23514
INSERT INTO readings_default (device_id, ts, value) VALUES (1, '2025-04-15 00:15+00', 1);
INSERT INTO readings (device_id, ts, value) VALUES (1, '2025-09-01 00:10+00', 1)
    RETURNING tableoid::regclass, id;

------------------------------------------------------------------------------
-- Indexes: BRIN across the parent, a btree built partition by partition.
------------------------------------------------------------------------------

SET max_parallel_maintenance_workers = 0;
CREATE INDEX readings_ts_brin ON readings USING brin (ts) WITH (pages_per_range = 16);
--@ error 0A000
CREATE INDEX CONCURRENTLY readings_quality_idx ON readings (quality, ts) WHERE quality > 0;

-- An index on the parent alone is invalid until every partition has one.
CREATE INDEX readings_quality_idx ON ONLY readings (quality, ts) WHERE quality > 0;
CREATE INDEX readings_2025_03_quality_idx ON ONLY readings_2025_03 (quality, ts) WHERE quality > 0;
CREATE INDEX CONCURRENTLY readings_2025_01_quality_idx ON readings_2025_01 (quality, ts) WHERE quality > 0;
CREATE INDEX CONCURRENTLY readings_2025_02_quality_idx ON readings_2025_02 (quality, ts) WHERE quality > 0;
CREATE INDEX readings_2025_04_quality_idx ON readings_2025_04 (quality, ts) WHERE quality > 0;
-- Not the same definition: it cannot be attached.
CREATE INDEX readings_2025_05_quality_bad ON readings_2025_05 (quality, ts);
--@ error 42P17
ALTER INDEX readings_quality_idx ATTACH PARTITION readings_2025_05_quality_bad;
DROP INDEX readings_2025_05_quality_bad;
ALTER INDEX readings_quality_idx ATTACH PARTITION readings_2025_01_quality_idx;
ALTER INDEX readings_quality_idx ATTACH PARTITION readings_2025_02_quality_idx;
ALTER INDEX readings_quality_idx ATTACH PARTITION readings_2025_03_quality_idx;
ALTER INDEX readings_quality_idx ATTACH PARTITION readings_2025_04_quality_idx;

SELECT i.indexrelid::regclass, i.indrelid::regclass, i.indisvalid, i.indisready
FROM pg_index i
WHERE i.indexrelid::regclass::text LIKE '%quality%'
ORDER BY i.indexrelid::regclass::text;

-- The rest are made by CREATE INDEX on each one, which an existing matching
-- index on the parent picks up: the remaining partitions get theirs.
CREATE INDEX readings_2025_03_h0_q ON readings_2025_03_h0 (quality, ts) WHERE quality > 0;
ALTER INDEX readings_2025_03_quality_idx ATTACH PARTITION readings_2025_03_h0_q;
CREATE INDEX readings_2025_03_h1_q ON readings_2025_03_h1 (quality, ts) WHERE quality > 0;
ALTER INDEX readings_2025_03_quality_idx ATTACH PARTITION readings_2025_03_h1_q;
CREATE INDEX readings_2025_03_h2_q ON readings_2025_03_h2 (quality, ts) WHERE quality > 0;
ALTER INDEX readings_2025_03_quality_idx ATTACH PARTITION readings_2025_03_h2_q;
CREATE INDEX readings_2025_03_h3_q ON readings_2025_03_h3 (quality, ts) WHERE quality > 0;
ALTER INDEX readings_2025_03_quality_idx ATTACH PARTITION readings_2025_03_h3_q;
CREATE INDEX readings_2025_05_q ON readings_2025_05 (quality, ts) WHERE quality > 0;
ALTER INDEX readings_quality_idx ATTACH PARTITION readings_2025_05_q;
CREATE INDEX readings_2025_06_q ON readings_2025_06 (quality, ts) WHERE quality > 0;
ALTER INDEX readings_quality_idx ATTACH PARTITION readings_2025_06_q;
CREATE INDEX readings_2024_12_q ON readings_2024_12 (quality, ts) WHERE quality > 0;
ALTER INDEX readings_quality_idx ATTACH PARTITION readings_2024_12_q;
CREATE INDEX readings_default_q ON readings_default (quality, ts) WHERE quality > 0;
ALTER INDEX readings_quality_idx ATTACH PARTITION readings_default_q;

SELECT i.indexrelid::regclass, i.indisvalid, inhparent::regclass AS parent_index,
       pg_relation_size(i.indexrelid) AS bytes
FROM pg_index i LEFT JOIN pg_inherits ON inhrelid = i.indexrelid
WHERE i.indexrelid::regclass::text LIKE '%quality%' OR i.indexrelid::regclass::text LIKE '%\_q'
ORDER BY i.indexrelid::regclass::text;

SELECT c.relname, c.relkind, am.amname, pg_relation_size(c.oid) AS bytes
FROM pg_class c JOIN pg_am am ON am.oid = c.relam
WHERE c.relname LIKE 'readings%brin%' OR c.relname LIKE 'readings%ts_idx%'
ORDER BY c.relname;

------------------------------------------------------------------------------
-- Partition pruning.
------------------------------------------------------------------------------

ANALYZE readings;
-- At plan time, by range and by hash.
EXPLAIN (COSTS OFF)
SELECT device_id, count(*), max(value) FROM readings
WHERE ts >= '2025-02-10' AND ts < '2025-02-12' GROUP BY device_id;
EXPLAIN (COSTS OFF)
SELECT ts, value FROM readings
WHERE device_id = 17 AND ts >= '2025-03-10' AND ts < '2025-03-11';
EXPLAIN (COSTS OFF)
SELECT ts, value FROM readings
WHERE device_id IN (17, 18) AND ts >= '2025-03-10' AND ts < '2025-04-02' AND quality > 0;
EXPLAIN (COSTS OFF)
SELECT count(*) FROM readings WHERE ts < '2024-01-01';

SELECT device_id, count(*), max(value), min(ts), max(ts) FROM readings
WHERE device_id IN (17, 18) AND ts >= '2025-03-10' AND ts < '2025-03-11'
GROUP BY device_id ORDER BY device_id;
SELECT ts, value, quality FROM readings
WHERE quality > 0 AND ts >= '2025-03-10' AND ts < '2025-04-02' ORDER BY ts, device_id;

-- At run time: a generic plan prunes when it starts ...
SET max_parallel_workers_per_gather = 0;
PREPARE window_stats(timestamptz, timestamptz) AS
SELECT device_id, count(*) AS n, max(value) AS peak, round(avg(value), 3) AS mean
FROM readings WHERE ts >= $1 AND ts < $2 AND device_id <= 3
GROUP BY device_id ORDER BY device_id;
SET plan_cache_mode = force_generic_plan;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
EXECUTE window_stats('2025-04-03', '2025-04-04');
EXECUTE window_stats('2025-04-03', '2025-04-04');
EXECUTE window_stats('2025-02-27', '2025-03-02');
RESET plan_cache_mode;
DEALLOCATE window_stats;

-- ... and while it runs, from values only an earlier step knows.
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
SELECT count(*), min(ts) FROM readings
WHERE ts >= (SELECT max(ts) - interval '6 hours' FROM readings_2025_04);
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
SELECT v.t, r.ts, r.value
FROM (VALUES (timestamptz '2025-01-15 12:00+00'), ('2025-04-20 12:00+00')) v(t)
     CROSS JOIN LATERAL (SELECT ts, value FROM readings
                         WHERE device_id = 3 AND ts >= v.t AND ts < v.t + interval '2 hours'
                         ORDER BY ts) r;
SELECT v.t, r.ts, r.value
FROM (VALUES (timestamptz '2025-01-15 12:00+00'), ('2025-04-20 12:00+00')) v(t)
     CROSS JOIN LATERAL (SELECT ts, value FROM readings
                         WHERE device_id = 3 AND ts >= v.t AND ts < v.t + interval '2 hours'
                         ORDER BY ts) r
ORDER BY v.t, r.ts;
-- With pruning switched off every partition is scanned.
SET enable_partition_pruning = off;
EXPLAIN (COSTS OFF)
SELECT count(*) FROM readings WHERE ts >= '2025-02-10' AND ts < '2025-02-12';
SELECT count(*) FROM readings WHERE ts >= '2025-02-10' AND ts < '2025-02-12';
RESET enable_partition_pruning;
RESET max_parallel_workers_per_gather;

------------------------------------------------------------------------------
-- Partition-wise aggregation and joins.
------------------------------------------------------------------------------

EXPLAIN (COSTS OFF)
SELECT ts, count(*) FROM readings WHERE device_id <= 2 GROUP BY ts;
SET enable_partitionwise_aggregate = on;
EXPLAIN (COSTS OFF)
SELECT ts, count(*) FROM readings WHERE device_id <= 2 GROUP BY ts;
EXPLAIN (COSTS OFF)
SELECT device_id, count(*), sum(value) FROM readings GROUP BY device_id;
CREATE TABLE per_device_pw AS
SELECT device_id, count(*) AS n, sum(value) AS total, max(value) AS peak FROM readings GROUP BY device_id
ORDER BY device_id;
RESET enable_partitionwise_aggregate;
CREATE TABLE per_device AS
SELECT device_id, count(*) AS n, sum(value) AS total, max(value) AS peak FROM readings GROUP BY device_id
ORDER BY device_id;
SELECT (SELECT count(*) FROM (TABLE per_device EXCEPT TABLE per_device_pw) x) AS only_plain,
       (SELECT count(*) FROM (TABLE per_device_pw EXCEPT TABLE per_device) x) AS only_pw,
       (SELECT sum(n) FROM per_device) AS rows, (SELECT sum(total) FROM per_device) AS total;
SELECT * FROM per_device WHERE device_id IN (1, 7, 13, 19, 40) ORDER BY device_id;

-- Alerts and readings have the same bounds for the months alerts has.
EXPLAIN (COSTS OFF)
SELECT a.level, count(*), max(r.value) FROM alerts a JOIN readings r USING (device_id, ts) GROUP BY a.level;
SET enable_partitionwise_join = on;
EXPLAIN (COSTS OFF)
SELECT a.level, count(*), max(r.value) FROM alerts a JOIN readings r USING (device_id, ts) GROUP BY a.level;
SELECT a.level, count(*), max(r.value), min(r.value) FROM alerts a JOIN readings r USING (device_id, ts)
GROUP BY a.level ORDER BY a.level;
RESET enable_partitionwise_join;
SELECT a.level, count(*), max(r.value), min(r.value) FROM alerts a JOIN readings r USING (device_id, ts)
GROUP BY a.level ORDER BY a.level;

------------------------------------------------------------------------------
-- Time buckets and zones.
------------------------------------------------------------------------------

-- Six devices, six offsets: fifteen-minute buckets anchored at midnight.
SELECT date_bin('15 minutes', ts, timestamptz '2025-01-01') AS bucket,
       count(*), string_agg(device_id::text, ',' ORDER BY device_id) AS devices,
       round(avg(value), 3) AS mean
FROM readings
WHERE device_id BETWEEN 1 AND 6 AND ts >= '2025-02-03 00:00+00' AND ts < '2025-02-03 02:00+00'
GROUP BY 1 ORDER BY 1;
-- Anchored elsewhere, the same buckets shift.
SELECT date_bin('90 minutes', ts, timestamptz '2025-01-01 00:20+00') AS bucket, count(*), min(ts), max(ts)
FROM readings
WHERE device_id = 2 AND ts >= '2025-02-03 00:00+00' AND ts < '2025-02-03 06:00+00'
GROUP BY 1 ORDER BY 1;

-- New York's spring-forward day has 23 hours; Sydney fell back on 6 April.
SELECT date_trunc('day', ts, 'America/New_York') AS ny_day, count(*), min(ts), max(ts)
FROM readings WHERE device_id = 6 AND ts >= '2025-03-08 05:00+00' AND ts < '2025-03-11 04:00+00'
GROUP BY 1 ORDER BY 1;
SELECT date_trunc('day', ts, 'Australia/Sydney') AS syd_day, count(*)
FROM readings WHERE device_id = 6 AND ts >= '2025-04-04 13:00+00' AND ts < '2025-04-07 14:00+00'
GROUP BY 1 ORDER BY 1;
SET timezone = 'America/New_York';
SELECT date_trunc('day', ts) AS local_day, count(*), min(ts), max(ts),
       min(ts AT TIME ZONE 'UTC') AS min_utc
FROM readings WHERE device_id = 6 AND ts >= '2025-03-08 05:00+00' AND ts < '2025-03-11 04:00+00'
GROUP BY 1 ORDER BY 1;
SELECT ts, date_trunc('hour', ts) AS hour, ts::date AS day, extract(hour FROM ts) AS h,
       to_char(ts, 'YYYY-MM-DD HH24:MI TZ OF') AS shown
FROM readings WHERE device_id = 6 AND ts >= '2025-03-09 05:00+00' AND ts < '2025-03-09 09:00+00'
ORDER BY ts;
RESET timezone;

-- Each site's own calendar day.
SELECT s.site, (r.ts AT TIME ZONE s.tz)::date AS local_day, count(*), round(avg(r.value), 2) AS mean,
       min(r.ts AT TIME ZONE s.tz) AS first_local
FROM readings r JOIN devices d USING (device_id) JOIN sites s USING (site)
WHERE r.ts >= '2025-04-06 00:00+00' AND r.ts < '2025-04-07 00:00+00'
GROUP BY 1, 2 ORDER BY 1, 2;

------------------------------------------------------------------------------
-- Gaps, windows, percentiles.
------------------------------------------------------------------------------

-- Device 7's six missing hours, filled by the last value seen and by
-- interpolation between the neighbours.
SELECT g.h, r.value, r.value IS NULL AS missing, carried.value AS carried, carried.ts AS carried_from,
       last_value(r.value) IGNORE NULLS OVER (ORDER BY g.h) AS locf
FROM generate_series(timestamptz '2025-02-11 14:10+00', timestamptz '2025-02-11 23:10+00', interval '1 hour') g(h)
     LEFT JOIN readings r ON r.device_id = 7 AND r.ts = g.h
     LEFT JOIN LATERAL (SELECT ts, value FROM readings r2
                        WHERE r2.device_id = 7 AND r2.ts <= g.h AND r2.ts > g.h - interval '1 day'
                        ORDER BY r2.ts DESC LIMIT 1) carried ON true
ORDER BY g.h;

WITH hours AS (
    SELECT g.h, r.value
    FROM generate_series(timestamptz '2025-02-11 14:10+00', timestamptz '2025-02-11 23:10+00', interval '1 hour') g(h)
         LEFT JOIN readings r ON r.device_id = 7 AND r.ts = g.h
), framed AS (
    SELECT h, value,
           last_value(value) IGNORE NULLS OVER (ORDER BY h) AS before_v,
           last_value(CASE WHEN value IS NOT NULL THEN h END) IGNORE NULLS OVER (ORDER BY h) AS before_h,
           first_value(value) IGNORE NULLS OVER (ORDER BY h ROWS BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING) AS after_v,
           first_value(CASE WHEN value IS NOT NULL THEN h END) IGNORE NULLS OVER (ORDER BY h ROWS BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING) AS after_h
    FROM hours
)
SELECT h, value,
       coalesce(value, round(before_v + (after_v - before_v)
                * (extract(epoch FROM h - before_h) / extract(epoch FROM after_h - before_h)), 2)) AS filled
FROM framed ORDER BY h;

-- Moving averages over a time range, and deltas, across device 13's outage.
SELECT ts, value,
       count(*) OVER w AS n_3h, round(avg(value) OVER w, 3) AS avg_3h,
       value - lag(value) OVER o AS delta,
       lead(ts) OVER o - ts AS next_after,
       round(avg(value) OVER (ORDER BY ts ROWS BETWEEN 2 PRECEDING AND CURRENT ROW), 3) AS avg_3rows
FROM readings
WHERE device_id = 13 AND ts >= '2025-03-25 04:00+00' AND ts < '2025-03-29 15:00+00'
  AND (ts < '2025-03-25 09:00+00' OR ts >= '2025-03-29 10:00+00')
WINDOW w AS (ORDER BY ts RANGE BETWEEN interval '3 hours' PRECEDING AND CURRENT ROW),
       o AS (ORDER BY ts)
ORDER BY ts;

-- Outages found from the data: consecutive readings more than an hour apart.
SELECT device_id, prev_ts, ts, ts - prev_ts AS gap
FROM (SELECT device_id, ts, lag(ts) OVER (PARTITION BY device_id ORDER BY ts) AS prev_ts
      FROM readings WHERE ts >= '2025-01-01' AND ts < '2025-05-01') s
WHERE ts - prev_ts > interval '1 hour'
ORDER BY device_id, ts;

-- First, last, high and low of each six-hour bucket.
SELECT DISTINCT date_bin('6 hours', ts, timestamptz '2025-01-01') AS bucket,
       first_value(value) OVER b AS open, last_value(value) OVER b AS close,
       max(value) OVER b AS high, min(value) OVER b AS low, count(*) OVER b AS n
FROM readings
WHERE device_id = 21 AND ts >= '2025-04-10' AND ts < '2025-04-12'
WINDOW b AS (PARTITION BY date_bin('6 hours', ts, timestamptz '2025-01-01') ORDER BY ts
             ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING)
ORDER BY bucket;

-- Percentiles per kind of device for April.
SELECT d.kind, count(*),
       percentile_cont(ARRAY[0.5, 0.9, 0.99]) WITHIN GROUP (ORDER BY r.value) AS p50_90_99,
       percentile_disc(0.5) WITHIN GROUP (ORDER BY r.value) AS median,
       mode() WITHIN GROUP (ORDER BY r.quality) AS usual_quality,
       round(stddev_samp(r.value), 4) AS sd
FROM readings r JOIN devices d USING (device_id)
WHERE r.ts >= '2025-04-01' AND r.ts < '2025-05-01'
GROUP BY d.kind ORDER BY d.kind;

-- Rank of each reading within its device's day, and the day's quartiles.
SELECT ts, value, rank() OVER d AS rank, ntile(4) OVER d AS quartile,
       round(percent_rank() OVER d::numeric, 4) AS pct, round(cume_dist() OVER d::numeric, 4) AS cume
FROM readings WHERE device_id = 9 AND ts >= '2025-04-02' AND ts < '2025-04-03'
WINDOW d AS (ORDER BY value DESC, ts)
ORDER BY ts;

-- Downsampled to four-hour buckets for a dashboard.
SELECT device_id, date_bin('4 hours', ts, timestamptz '2025-01-01') AS bucket,
       count(*), min(value), max(value), round(avg(value), 2) AS mean,
       count(*) FILTER (WHERE quality > 0) AS flagged
FROM readings
WHERE device_id IN (4, 5) AND ts >= '2025-05-03' AND ts < '2025-05-04'
GROUP BY 1, 2 ORDER BY 1, 2;

-- The two highest peaks of April at every site.
SELECT site, device_id, peak, rn
FROM (SELECT d.site, r.device_id, max(r.value) AS peak,
             row_number() OVER (PARTITION BY d.site ORDER BY max(r.value) DESC, r.device_id) AS rn
      FROM readings r JOIN devices d USING (device_id)
      WHERE r.ts >= '2025-04-01' AND r.ts < '2025-05-01'
      GROUP BY d.site, r.device_id) s
WHERE rn <= 2
ORDER BY site, rn;

-- The latest reading of every device, two ways that must agree.
CREATE TABLE latest_a AS
SELECT DISTINCT ON (device_id) device_id, ts, value, id
FROM readings WHERE ts < '2025-06-01' ORDER BY device_id, ts DESC;
CREATE TABLE latest_b AS
SELECT d.device_id, r.ts, r.value, r.id
FROM devices d CROSS JOIN LATERAL (SELECT ts, value, id FROM readings r
                                   WHERE r.device_id = d.device_id AND r.ts < '2025-06-01'
                                   ORDER BY ts DESC LIMIT 1) r;
EXPLAIN (COSTS OFF)
SELECT d.device_id, r.ts, r.value, r.id
FROM devices d CROSS JOIN LATERAL (SELECT ts, value, id FROM readings r
                                   WHERE r.device_id = d.device_id AND r.ts < '2025-06-01'
                                   ORDER BY ts DESC LIMIT 1) r;
SELECT (SELECT count(*) FROM (TABLE latest_a EXCEPT TABLE latest_b) x) AS a_only,
       (SELECT count(*) FROM (TABLE latest_b EXCEPT TABLE latest_a) x) AS b_only;
SELECT * FROM latest_a WHERE device_id % 8 = 2 ORDER BY device_id;

------------------------------------------------------------------------------
-- Rows that move.
------------------------------------------------------------------------------

-- Device 40's clock was half an hour slow at the end of April: of its last
-- two readings one stays in April, the other belongs in May and moves.
SELECT tableoid::regclass, id, ts, value FROM readings
WHERE device_id = 40 AND ts >= '2025-04-30 22:00+00' ORDER BY ts LIMIT 4;
UPDATE readings SET ts = ts + interval '30 minutes'
WHERE device_id = 40 AND ts >= '2025-04-30 22:00+00' AND ts < '2025-05-01'
RETURNING tableoid::regclass, id, ts;
SELECT tableoid::regclass, id, ts, value FROM readings
WHERE device_id = 40 AND ts >= '2025-04-30 22:00+00' AND ts < '2025-05-02 02:00+00' ORDER BY ts;
-- Within one partition a row cannot leave it.
--@ error 23514
UPDATE readings_2025_04 SET ts = ts + interval '1 month' WHERE device_id = 40 AND ts = '2025-04-30 21:40+00';
-- A value raised above 150 is flagged by the BEFORE trigger.
UPDATE readings SET value = value + 120
WHERE device_id = 40 AND ts = '2025-04-30 21:40+00'
RETURNING id, value, quality, spike, value_m;
-- Into the default and out again.
UPDATE readings SET ts = '2025-09-02 00:40+00' WHERE device_id = 40 AND ts = '2025-04-30 21:40+00'
RETURNING tableoid::regclass, id;
DELETE FROM readings WHERE device_id = 40 AND ts = '2025-09-02 00:40+00' RETURNING tableoid::regclass, id;
-- The tracing triggers go, from the parent and so from every partition.
DROP TRIGGER readings_trace_b ON readings;
--@ error 2BP01
DROP TRIGGER readings_trace_a ON readings_2025_04;
DROP TRIGGER readings_trace_a ON readings;
SELECT count(*) FROM pg_trigger WHERE tgname LIKE 'readings_trace%';
SELECT n, op, rows, first_ts, last_ts FROM load_log ORDER BY n;

------------------------------------------------------------------------------
-- Rolling up and archiving January.
------------------------------------------------------------------------------

CREATE TABLE daily_rollup (
    device_id int NOT NULL REFERENCES devices,
    day       date NOT NULL,
    n         int NOT NULL,
    min_v     numeric(8,2) NOT NULL,
    max_v     numeric(8,2) NOT NULL,
    sum_v     numeric NOT NULL,
    spikes    int NOT NULL,
    PRIMARY KEY (device_id, day)
);

-- Half the month first.
INSERT INTO daily_rollup
SELECT device_id, (ts AT TIME ZONE 'UTC')::date, count(*), min(value), max(value), sum(value),
       count(*) FILTER (WHERE spike)
FROM readings WHERE ts >= '2025-01-01' AND ts < '2025-01-16'
GROUP BY 1, 2;
-- Then corrections for the 10th arrive (half-hour readings from device 5) ...
INSERT INTO readings (device_id, ts, value)
SELECT 5, reading_ts(5, h) + interval '30 minutes', reading_value(5, h) + 1
FROM generate_series(216, 239) h;
-- ... and the whole month is rolled up: new days inserted, changed days
-- updated, the rest left alone.
WITH up AS (
    INSERT INTO daily_rollup AS t
    SELECT device_id, (ts AT TIME ZONE 'UTC')::date, count(*), min(value), max(value), sum(value),
           count(*) FILTER (WHERE spike)
    FROM readings WHERE ts >= '2025-01-01' AND ts < '2025-02-01'
    GROUP BY 1, 2
    ON CONFLICT (device_id, day) DO UPDATE
        SET n = excluded.n, min_v = excluded.min_v, max_v = excluded.max_v,
            sum_v = excluded.sum_v, spikes = excluded.spikes
        WHERE t.n <> excluded.n
    RETURNING old.n AS old_n, new.n AS new_n, new.device_id, new.day
)
SELECT old_n IS NULL AS inserted, count(*), min(day), max(day), sum(new_n) AS rows
FROM up GROUP BY 1 ORDER BY 1;
SELECT * FROM daily_rollup WHERE device_id = 5 AND day BETWEEN '2025-01-09' AND '2025-01-11' ORDER BY day;
SELECT count(*), sum(n), sum(spikes), min(day), max(day) FROM daily_rollup;

-- Per site and month, kept by MERGE.
CREATE TABLE site_month (
    site     text NOT NULL REFERENCES sites,
    month    date NOT NULL,
    readings bigint NOT NULL,
    peak     numeric(8,2) NOT NULL,
    spikes   bigint NOT NULL,
    PRIMARY KEY (site, month)
);
INSERT INTO site_month VALUES ('ams', '2025-01-01', 1, 1, 0), ('ams', '2024-11-01', 5, 5, 0);
WITH m AS (
    MERGE INTO site_month t
    USING (SELECT d.site, date_trunc('month', r.day)::date AS month, sum(r.n) AS readings,
                  max(r.max_v) AS peak, sum(r.spikes) AS spikes
           FROM daily_rollup r JOIN devices d USING (device_id)
           GROUP BY 1, 2) s
    ON t.site = s.site AND t.month = s.month
    WHEN MATCHED AND t.readings = s.readings THEN DO NOTHING
    WHEN MATCHED THEN UPDATE SET readings = s.readings, peak = s.peak, spikes = s.spikes
    WHEN NOT MATCHED THEN INSERT VALUES (s.site, s.month, s.readings, s.peak, s.spikes)
    WHEN NOT MATCHED BY SOURCE THEN DELETE
    RETURNING merge_action() AS action, old.readings AS old_readings, t.*
)
SELECT * FROM m ORDER BY site, month;
-- Run again, it has nothing to do.
MERGE INTO site_month t
USING (SELECT d.site, date_trunc('month', r.day)::date AS month, sum(r.n) AS readings,
              max(r.max_v) AS peak, sum(r.spikes) AS spikes
       FROM daily_rollup r JOIN devices d USING (device_id)
       GROUP BY 1, 2) s
ON t.site = s.site AND t.month = s.month
WHEN MATCHED AND t.readings = s.readings THEN DO NOTHING
WHEN MATCHED THEN UPDATE SET readings = s.readings, peak = s.peak, spikes = s.spikes
WHEN NOT MATCHED THEN INSERT VALUES (s.site, s.month, s.readings, s.peak, s.spikes);

-- A dashboard's view of the rollups.
CREATE MATERIALIZED VIEW site_daily AS
SELECT d.site, r.day, sum(r.n) AS n, max(r.max_v) AS peak, sum(r.spikes) AS spikes
FROM daily_rollup r JOIN devices d USING (device_id)
GROUP BY 1, 2;
--@ error 55000
REFRESH MATERIALIZED VIEW CONCURRENTLY site_daily;
CREATE UNIQUE INDEX site_daily_key ON site_daily (site, day);
SELECT * FROM site_daily WHERE day IN ('2025-01-10', '2025-01-31') ORDER BY site, day;

-- The compressed archive: one row per device and month, arrays of times
-- and values.
CREATE TABLE readings_archive (
    device_id int NOT NULL REFERENCES devices,
    month     date NOT NULL,
    n         int NOT NULL,
    ts        timestamptz[] NOT NULL,
    vals      numeric(8,2)[] NOT NULL,
    PRIMARY KEY (device_id, month),
    CHECK (cardinality(ts) = n AND cardinality(vals) = n)
);
INSERT INTO readings_archive
SELECT device_id, '2025-01-01', count(*), array_agg(ts ORDER BY ts), array_agg(value ORDER BY ts)
FROM readings_2025_01 GROUP BY device_id;
SELECT device_id, n, pg_column_size(ts) AS ts_bytes, pg_column_compression(ts) AS ts_method,
       pg_column_size(vals) AS vals_bytes, pg_column_compression(vals) AS vals_method,
       vals[1:3] AS first_vals, ts[n] AS last_ts
FROM readings_archive WHERE device_id IN (1, 5, 40) ORDER BY device_id;
-- Unpacked, the archive is exactly the partition.
SELECT (SELECT count(*) FROM (SELECT device_id, ts, value FROM readings_2025_01
                              EXCEPT
                              SELECT a.device_id, u.ts, u.v FROM readings_archive a, unnest(a.ts, a.vals) u(ts, v)) x) AS missing,
       (SELECT count(*) FROM (SELECT a.device_id, u.ts, u.v FROM readings_archive a, unnest(a.ts, a.vals) u(ts, v)
                              EXCEPT
                              SELECT device_id, ts, value FROM readings_2025_01) x) AS extra,
       (SELECT sum(n) FROM readings_archive) AS archived;
SELECT u.ord, u.ts, u.v
FROM readings_archive a, unnest(a.ts, a.vals) WITH ORDINALITY u(ts, v, ord)
WHERE a.device_id = 5 AND u.ts >= '2025-01-10 23:00+00' AND u.ts < '2025-01-11 01:00+00'
ORDER BY u.ord;
--@ error 23514
INSERT INTO readings_archive VALUES (1, '2024-12-01', 2, '{2024-12-01 00:10+00}', '{1,2}');

-- Retiring January: its alerts point at it, so they go first.
--@ error 23503
ALTER TABLE readings DETACH PARTITION readings_2025_01;
SELECT count(*) AS january_alerts FROM alerts_2025_01;
ALTER TABLE alerts DETACH PARTITION alerts_2025_01;
DROP TABLE alerts_2025_01;
SELECT c.relname, pg_relation_size(c.oid) AS heap, pg_indexes_size(c.oid) AS indexes,
       pg_total_relation_size(c.oid) AS total
FROM pg_class c WHERE c.relname IN ('readings_2025_01', 'readings_archive') ORDER BY c.relname;
ALTER TABLE readings DETACH PARTITION readings_2025_01;
SELECT conname, contype, conparentid <> 0 AS inherited FROM pg_constraint
WHERE conrelid = 'readings_2025_01'::regclass ORDER BY conname;
SELECT count(*), min(ts) FROM readings WHERE ts < '2025-02-01' AND ts >= '2025-01-01';
EXPLAIN (COSTS OFF) SELECT count(*) FROM readings WHERE ts < '2025-02-01';
DROP TABLE readings_2025_01;

SELECT sum(pg_relation_size(relid)) AS heap_bytes, count(*) FILTER (WHERE isleaf) AS leaves
FROM pg_partition_tree('readings');

------------------------------------------------------------------------------
-- February: retention by DELETE, then a concurrent detach.
------------------------------------------------------------------------------

SELECT pg_relation_size('readings_2025_02') AS heap, pg_indexes_size('readings_2025_02') AS indexes,
       (SELECT count(*) FROM readings_2025_02) AS rows, (SELECT count(*) FROM alerts_2025_02) AS alerts;
-- Deleting the first half cascades to the alerts and leaves the file as big.
DELETE FROM readings WHERE ts >= '2025-02-01' AND ts < '2025-02-15';
SELECT pg_relation_size('readings_2025_02') AS heap, (SELECT count(*) FROM readings_2025_02) AS rows,
       (SELECT count(*) FROM alerts_2025_02) AS alerts;
VACUUM readings_2025_02;
SELECT pg_relation_size('readings_2025_02') AS heap, pg_indexes_size('readings_2025_02') AS indexes,
       c.relpages, c.reltuples, c.relallvisible
FROM pg_class c WHERE c.oid = 'readings_2025_02'::regclass;
-- Deleting the second half lets VACUUM give the space back.
DELETE FROM readings WHERE ts >= '2025-02-15' AND ts < '2025-02-22';
VACUUM readings_2025_02;
SELECT pg_relation_size('readings_2025_02') AS heap, c.relpages, c.reltuples
FROM pg_class c WHERE c.oid = 'readings_2025_02'::regclass;

-- A concurrent detach cannot run in a transaction block, nor while there
-- is a default partition.
BEGIN;
--@ error 25001
ALTER TABLE readings DETACH PARTITION readings_2025_02 CONCURRENTLY;
ROLLBACK;
--@ error 55000
ALTER TABLE readings DETACH PARTITION readings_2025_02 CONCURRENTLY;
ALTER TABLE alerts DETACH PARTITION alerts_2025_02;
DROP TABLE alerts_2025_02;
ALTER TABLE readings DETACH PARTITION readings_default;
ALTER TABLE readings DETACH PARTITION readings_2025_02 CONCURRENTLY;
ALTER TABLE readings ATTACH PARTITION readings_default DEFAULT;
SELECT c.relname, c.relispartition, i.inhparent::regclass, i.inhdetachpending
FROM pg_class c LEFT JOIN pg_inherits i ON i.inhrelid = c.oid
WHERE c.relname IN ('readings_2025_02', 'readings_default') ORDER BY c.relname;
-- February's remaining week goes into the archive with pglz, then away.
ALTER TABLE readings_archive ALTER COLUMN vals SET COMPRESSION pglz;
INSERT INTO readings_archive
SELECT device_id, '2025-02-01', count(*), array_agg(ts ORDER BY ts), array_agg(value ORDER BY ts)
FROM readings_2025_02 GROUP BY device_id;
SELECT month, count(*), sum(n), min(pg_column_compression(vals)), max(pg_column_compression(vals)),
       sum(pg_column_size(vals)) AS vals_bytes
FROM readings_archive GROUP BY month ORDER BY month;
DROP TABLE readings_2025_02;

-- December's late rows are judged junk: truncated, not dropped.  Its
-- partition is referenced by the alerts' foreign key.
--@ error 0A000
TRUNCATE readings_2024_12;
TRUNCATE readings_2024_12, alerts;
SELECT (SELECT count(*) FROM readings_2024_12) AS december, (SELECT count(*) FROM alerts) AS alerts,
       pg_relation_size('readings_2024_12') AS heap;

------------------------------------------------------------------------------
-- The schema changes under the data.
------------------------------------------------------------------------------

CREATE TABLE files_before AS
SELECT c.relname, c.relfilenode FROM pg_partition_tree('readings') t JOIN pg_class c ON c.oid = t.relid;
-- A column with a default: no partition is rewritten.
ALTER TABLE readings ADD COLUMN unit text NOT NULL DEFAULT 'C';
SELECT c.relname, c.relfilenode = b.relfilenode AS same_file, a.atthasmissing, a.attmissingval
FROM pg_partition_tree('readings') t JOIN pg_class c ON c.oid = t.relid
     JOIN files_before b USING (relname)
     JOIN pg_attribute a ON a.attrelid = c.oid AND a.attname = 'unit'
ORDER BY c.relname;
UPDATE readings SET unit = 'kW' FROM devices d
WHERE d.device_id = readings.device_id AND d.kind = 'power' AND readings.ts >= '2025-05-10';
SELECT unit, count(*), min(ts) FROM readings WHERE ts >= '2025-05-01' GROUP BY unit ORDER BY unit;
-- A table without the column cannot become a partition.
CREATE TABLE readings_2025_07 (id bigint NOT NULL, device_id int NOT NULL, ts timestamptz NOT NULL,
                               value numeric(8,2) NOT NULL CONSTRAINT readings_value_check CHECK (value >= 0),
                               quality smallint NOT NULL DEFAULT 0
                                   CONSTRAINT readings_quality_check CHECK (quality BETWEEN 0 AND 3),
                               value_m numeric GENERATED ALWAYS AS (value * 1000) STORED,
                               spike boolean GENERATED ALWAYS AS (value >= 100));
--@ error 42804
ALTER TABLE readings ATTACH PARTITION readings_2025_07 FOR VALUES FROM ('2025-07-01') TO ('2025-08-01');
ALTER TABLE readings_2025_07 ADD COLUMN unit text NOT NULL DEFAULT 'C';
ALTER TABLE readings ATTACH PARTITION readings_2025_07 FOR VALUES FROM ('2025-07-01') TO ('2025-08-01');
INSERT INTO readings (device_id, ts, value) VALUES (8, '2025-07-04 12:20+00', 50.5)
    RETURNING tableoid::regclass, id, unit, value_m, spike;

-- May and June become one partition.  This server has no MERGE PARTITIONS;
-- it is done by hand.
--@ error 42601
ALTER TABLE readings MERGE PARTITIONS (readings_2025_05, readings_2025_06) INTO readings_2025_05_06;
BEGIN;
ALTER TABLE readings DETACH PARTITION readings_2025_05;
ALTER TABLE readings DETACH PARTITION readings_2025_06;
CREATE TABLE readings_2025_05_06 (LIKE readings INCLUDING DEFAULTS INCLUDING CONSTRAINTS INCLUDING GENERATED,
    CONSTRAINT readings_2025_05_06_bound CHECK (ts >= '2025-05-01 00:00+00' AND ts < '2025-07-01 00:00+00'));
INSERT INTO readings_2025_05_06 (id, device_id, ts, value, quality, unit)
SELECT id, device_id, ts, value, quality, unit FROM readings_2025_05
UNION ALL
SELECT id, device_id, ts, value, quality, unit FROM readings_2025_06
ORDER BY ts, device_id;
SET LOCAL client_min_messages = debug1;
ALTER TABLE readings ATTACH PARTITION readings_2025_05_06 FOR VALUES FROM ('2025-05-01') TO ('2025-07-01');
RESET client_min_messages;
DROP TABLE readings_2025_05, readings_2025_06;
COMMIT;

SELECT t.relid, t.isleaf, pg_get_expr(c.relpartbound, c.oid) AS bound, c.reltuples
FROM pg_partition_tree('readings') t JOIN pg_class c ON c.oid = t.relid
ORDER BY t.level, t.relid::text;
SELECT i.indexrelid::regclass, i.indrelid::regclass, i.indisvalid, i.indisunique
FROM pg_index i WHERE i.indrelid = 'readings_2025_05_06'::regclass ORDER BY i.indexrelid::regclass::text;
SELECT tableoid::regclass, count(*), min(ts), max(ts), min(id), max(id), sum(value)
FROM readings WHERE ts >= '2025-05-01' GROUP BY tableoid ORDER BY tableoid::regclass::text;
-- The merged partition still has its identity, triggers and keys.
INSERT INTO readings (device_id, ts, value) VALUES (2, '2025-06-15 00:20+00', 155)
    RETURNING tableoid::regclass, id, quality, unit;
--@ error 23505
INSERT INTO readings (device_id, ts, value) VALUES (2, '2025-06-15 00:20+00', 1);
--@ error 23503
INSERT INTO readings (device_id, ts, value) VALUES (99, '2025-06-15 00:20+00', 1);
SELECT n, op, rows, first_ts, last_ts FROM load_log ORDER BY n DESC LIMIT 3;

------------------------------------------------------------------------------
-- The end of the story: sizes, statistics and plans of what is left.
------------------------------------------------------------------------------

VACUUM ANALYZE readings;
SELECT c.relname, c.relpages, c.reltuples, c.relallvisible, pg_relation_size(c.oid) AS heap,
       pg_indexes_size(c.oid) AS indexes
FROM pg_partition_tree('readings') t JOIN pg_class c ON c.oid = t.relid
ORDER BY c.relname;
SELECT sum(pg_total_relation_size(relid)) AS total_bytes FROM pg_partition_tree('readings');

REFRESH MATERIALIZED VIEW CONCURRENTLY site_daily;
SELECT site, count(*), sum(n), max(peak), sum(spikes) FROM site_daily GROUP BY site ORDER BY site;

EXPLAIN SELECT device_id, max(value) FROM readings WHERE ts >= '2025-04-20' AND ts < '2025-05-05' GROUP BY device_id;
EXPLAIN SELECT * FROM readings WHERE quality > 0 AND ts >= '2025-04-01';
EXPLAIN SELECT * FROM readings WHERE device_id = 3 ORDER BY ts DESC LIMIT 5;
SELECT id, ts, value, quality, unit FROM readings WHERE device_id = 3 ORDER BY ts DESC LIMIT 5;
SELECT d.site, count(*), round(avg(r.value), 3) AS mean, max(r.ts) AS last_seen
FROM readings r JOIN devices d USING (device_id)
GROUP BY d.site ORDER BY d.site;
