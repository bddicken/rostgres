-- What survives a restart: clean ones (fast, smart) and crashes
-- (immediate, after which the server replays its WAL).
--
-- Before every crash the last statement is a committed write in a table of
-- its own ("crashes").  Its commit flushes the WAL up to that point, so what
-- the crash leaves on disk is the same on every run; work done after it
-- would be flushed or not depending on the timing of the WAL writer.

--@ config max_prepared_transactions = 5

CREATE EXTENSION amcheck;
CREATE EXTENSION pg_visibility;

CREATE TABLE crashes (n int PRIMARY KEY, note text NOT NULL);

CREATE TABLE ledger (
    id     int PRIMARY KEY,
    grp    int NOT NULL,
    amount numeric(12,2) NOT NULL,
    note   text
);
INSERT INTO ledger
SELECT g, g % 7, round((g * 7919 % 10000) / 100.0, 2), CASE WHEN g % 50 = 0 THEN 'fifty' END
FROM generate_series(1, 2000) g;
CREATE INDEX ledger_grp_idx ON ledger (grp, amount);

CREATE UNLOGGED TABLE cache (k int PRIMARY KEY, v text NOT NULL);
INSERT INTO cache SELECT g, 'v' || g FROM generate_series(1, 500) g;

CREATE SEQUENCE ticket_seq;
CREATE TABLE tickets (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, label text NOT NULL);

CREATE TABLE docs (id int PRIMARY KEY, body text NOT NULL);
INSERT INTO docs
SELECT d, (SELECT string_agg(md5(d || ':' || i), '') FROM generate_series(1, 40 * d) i)
FROM generate_series(1, 6) d;
INSERT INTO docs VALUES (7, repeat('compressible ', 5000));

CREATE TABLE shapes (
    id    int PRIMARY KEY,
    code  text NOT NULL,
    tags  text[] NOT NULL,
    attrs jsonb NOT NULL,
    area  box NOT NULL,
    span  int4range NOT NULL,
    seen  timestamp NOT NULL
);
INSERT INTO shapes
SELECT g, 'C' || g % 97,
       ARRAY['t' || g % 7, 't' || g % 11],
       jsonb_build_object('kind', (ARRAY['a', 'b', 'c'])[1 + g % 3], 'n', g % 50),
       box(point(g % 100, g / 30), point(g % 100 + 2, g / 30 + 2)),
       int4range(g, g + g % 20 + 1),
       timestamp '2025-01-01 00:00:00' + g * interval '1 hour'
FROM generate_series(1, 3000) g;
CREATE INDEX shapes_code_hash ON shapes USING hash (code);
CREATE INDEX shapes_tags_gin ON shapes USING gin (tags);
CREATE INDEX shapes_attrs_gin ON shapes USING gin (attrs jsonb_path_ops);
CREATE INDEX shapes_area_gist ON shapes USING gist (area);
CREATE INDEX shapes_span_gist ON shapes USING gist (span);
CREATE INDEX shapes_seen_brin ON shapes USING brin (seen) WITH (pages_per_range = 4);
ANALYZE shapes;

CREATE TABLE doomed_truncate (x int);
INSERT INTO doomed_truncate SELECT generate_series(1, 300);
CREATE TABLE doomed_drop (x int);
INSERT INTO doomed_drop SELECT generate_series(1, 300);

SELECT nextval('ticket_seq'), nextval('ticket_seq'), nextval('ticket_seq');
INSERT INTO tickets (label) VALUES ('first'), ('second');
SELECT pg_current_xact_id();

-- Things a restart of any kind takes away, and one it brings.
CREATE TEMP TABLE scratch AS SELECT 1 AS x;
ALTER SYSTEM SET work_mem = '12MB';
ALTER SYSTEM SET random_page_cost = 1.5;
SHOW work_mem;

-- Two prepared transactions.
--@ session p
BEGIN;
INSERT INTO ledger VALUES (5001, 1, 10.00, 'p1'), (5002, 2, 20.00, 'p1');
UPDATE ledger SET note = 'touched by p1' WHERE id = 1;
PREPARE TRANSACTION 'p1';
BEGIN;
DELETE FROM ledger WHERE id = 2;
INSERT INTO tickets (label) VALUES ('from p2');
PREPARE TRANSACTION 'p2';
SELECT count(*) FROM pg_prepared_xacts;

--@ session main
SELECT transaction::text, gid, owner, database FROM pg_prepared_xacts ORDER BY gid;
SELECT id, note FROM ledger WHERE id IN (1, 2, 5001, 5002) ORDER BY id;
--@ error 55P03
SELECT id FROM ledger WHERE id = 1 FOR UPDATE NOWAIT;
SELECT l.locktype, c.relname, l.mode, l.granted
FROM pg_locks l LEFT JOIN pg_class c ON c.oid = l.relation
WHERE l.pid IS NULL AND l.locktype = 'relation'
ORDER BY 1, 2, 3, 4;

--@ restart fast

SHOW work_mem;
SHOW random_page_cost;
SELECT name, setting, applied, error FROM pg_file_settings
WHERE sourcefile LIKE '%postgresql.auto.conf' ORDER BY seqno;
--@ error 42P01
SELECT * FROM scratch;
SELECT count(*) FROM pg_class WHERE relname = 'scratch';
-- a clean restart keeps unlogged tables
SELECT count(*), min(k), max(k) FROM cache;
SELECT transaction::text, gid, owner, database FROM pg_prepared_xacts ORDER BY gid;
SELECT count(*), sum(amount) FROM ledger;
SELECT pg_current_xact_id();
COMMIT PREPARED 'p1';
SELECT id, grp, amount, note FROM ledger WHERE id IN (1, 2, 5001, 5002) ORDER BY id;
--@ error 42704
COMMIT PREPARED 'p1';
SELECT nextval('ticket_seq');

-- A large committed load, then a crash with no checkpoint in between.
CREATE TABLE bulk (id bigint PRIMARY KEY, grp int NOT NULL, payload text NOT NULL);
INSERT INTO bulk
SELECT g, g % 13, repeat(chr(97 + g % 26), 20 + g % 30)
FROM generate_series(1, 120000) g;
UPDATE bulk SET payload = upper(payload) WHERE id % 1000 = 0;
INSERT INTO cache SELECT g, 'late' FROM generate_series(501, 510) g;
INSERT INTO crashes VALUES (1, 'after the bulk load');

--@ restart immediate

SELECT * FROM crashes ORDER BY n;
SELECT count(*), sum(id), sum(length(payload)) FROM bulk;
SELECT grp, count(*), sum(id), count(*) FILTER (WHERE payload = upper(payload)) AS upper
FROM bulk GROUP BY grp ORDER BY grp;
-- a crash empties unlogged tables
SELECT count(*) FROM cache;
INSERT INTO cache VALUES (1, 'again') RETURNING *;
SELECT * FROM cache;
-- the sequence skips ahead to what it had logged
SELECT nextval('ticket_seq');
SELECT last_value, is_called FROM ticket_seq;
INSERT INTO tickets (label) VALUES ('after crash 1') RETURNING id, label;
SELECT transaction::text, gid FROM pg_prepared_xacts ORDER BY gid;
ROLLBACK PREPARED 'p2';
SELECT id, note FROM ledger WHERE id IN (1, 2) ORDER BY id;
SELECT id, label FROM tickets ORDER BY id;
SELECT pg_current_xact_id();
SELECT bt_index_check('bulk_pkey', true);
SELECT count(*) FROM verify_heapam('bulk');

--@ snapshot

-- A checkpoint, more work, then a crash in the middle of everything.
CHECKPOINT;
UPDATE ledger SET amount = amount * 2 WHERE grp = 3;
DELETE FROM bulk WHERE id % 10 = 0;
INSERT INTO shapes
SELECT g, 'C' || g % 97,
       ARRAY['t' || g % 7, 't' || g % 11, 'new'],
       jsonb_build_object('kind', 'd', 'n', g % 50),
       box(point(g % 100, g / 30), point(g % 100 + 2, g / 30 + 2)),
       int4range(g, g + 5),
       timestamp '2025-01-01 00:00:00' + g * interval '1 hour'
FROM generate_series(3001, 3600) g;
DELETE FROM shapes WHERE id % 9 = 0;
UPDATE shapes SET code = 'moved', tags = tags || 'upd'::text WHERE id % 25 = 0;
UPDATE docs SET body = body || 'tail' WHERE id = 3;
TRUNCATE doomed_truncate;
DROP TABLE doomed_drop;
SELECT nextval('ticket_seq');
SELECT pg_current_xact_id();

--@ session u
BEGIN;
INSERT INTO ledger VALUES (9001, 1, 1.00, 'never'), (9002, 2, 2.00, 'never');
UPDATE ledger SET note = 'never' WHERE id BETWEEN 10 AND 19;
CREATE TABLE ghost (x int);
INSERT INTO ghost VALUES (1);
ALTER TABLE docs ADD COLUMN extra int;
TRUNCATE shapes;
--@ session v
BEGIN;
UPDATE bulk SET grp = -1 WHERE id <= 100;
-- Not "TRUNCATE cache" here.  With an uncommitted TRUNCATE of this unlogged
-- table open at the crash, pristine 19.0 on macOS does not come back up:
-- 'FATAL: could not create file "base/5/NNNNN": File exists' at the end of
-- recovery.  That would be a test of its own once it is understood.
INSERT INTO cache VALUES (2, 'never');
--@ session p
BEGIN;
UPDATE ledger SET amount = 0 WHERE id = 3;
PREPARE TRANSACTION 'p3';
--@ session main
INSERT INTO crashes VALUES (2, 'in the middle of things');

--@ restart immediate

SELECT * FROM crashes ORDER BY n;
SELECT pg_current_xact_id();
SELECT relname FROM pg_class WHERE relname IN ('ghost', 'doomed_truncate', 'doomed_drop') ORDER BY 1;
SELECT attname FROM pg_attribute WHERE attrelid = 'docs'::regclass AND attnum > 0 ORDER BY attnum;
SELECT count(*) FROM doomed_truncate;
--@ error 42P01
SELECT count(*) FROM doomed_drop;
SELECT count(*), count(note), sum(amount) FROM ledger;
SELECT grp, count(*), sum(amount) FROM ledger GROUP BY grp ORDER BY grp;
SELECT id, note FROM ledger WHERE id BETWEEN 9 AND 11 OR id > 5000 ORDER BY id;
SELECT count(*), sum(id), min(grp) FROM bulk;
SELECT count(*) FROM cache;
SELECT nextval('ticket_seq');
SELECT transaction::text, gid FROM pg_prepared_xacts ORDER BY gid;
--@ error 55P03
SELECT id FROM ledger WHERE id = 3 FOR UPDATE NOWAIT;
COMMIT PREPARED 'p3';
SELECT id, amount FROM ledger WHERE id = 3;
SELECT count(*) FROM pg_prepared_xacts;

-- TOASTed values, stored out of line and compressed in line.
SELECT id, length(body), md5(body), pg_column_size(body) < length(body) AS compressed,
       right(body, 8)
FROM docs ORDER BY id;
SELECT pg_relation_size(reltoastrelid) / 8192 AS toast_pages FROM pg_class WHERE relname = 'docs';

-- Every index still answers, and answers the same as the table.
SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT count(*) FROM shapes WHERE code = 'C42';
SELECT count(*), min(id), max(id) FROM shapes WHERE code = 'C42';
SELECT count(*), min(id), max(id) FROM shapes WHERE code = 'moved';
EXPLAIN (COSTS OFF) SELECT count(*) FROM shapes WHERE tags @> ARRAY['t3', 't5'];
SELECT count(*), sum(id) FROM shapes WHERE tags @> ARRAY['t3', 't5'];
SELECT count(*), sum(id) FROM shapes WHERE tags @> ARRAY['new', 'upd'];
EXPLAIN (COSTS OFF) SELECT count(*) FROM shapes WHERE attrs @> '{"kind": "b", "n": 7}';
SELECT count(*), sum(id) FROM shapes WHERE attrs @> '{"kind": "b", "n": 7}';
SELECT count(*), sum(id) FROM shapes WHERE attrs @> '{"kind": "d"}';
EXPLAIN (COSTS OFF) SELECT count(*) FROM shapes WHERE area && box(point(10, 10), point(20, 20));
SELECT count(*), sum(id) FROM shapes WHERE area && box(point(10, 10), point(20, 20));
SELECT id FROM shapes ORDER BY area <-> point(50, 50), id LIMIT 5;
EXPLAIN (COSTS OFF) SELECT count(*) FROM shapes WHERE span @> 1500;
SELECT count(*), sum(id) FROM shapes WHERE span @> 1500;
SELECT count(*), sum(id) FROM shapes WHERE span && int4range(3300, 3310);
EXPLAIN (COSTS OFF) SELECT count(*) FROM shapes WHERE seen BETWEEN '2025-02-01' AND '2025-02-03';
SELECT count(*), min(id), max(id) FROM shapes WHERE seen BETWEEN '2025-02-01' AND '2025-02-03';
SELECT count(*), min(id), max(id) FROM shapes WHERE seen >= '2025-05-01';
EXPLAIN (COSTS OFF) SELECT grp, count(*) FROM ledger WHERE grp = 3 AND amount > 100 GROUP BY grp;
SELECT grp, count(*), sum(amount) FROM ledger WHERE grp = 3 AND amount > 100 GROUP BY grp;
RESET enable_seqscan;
SET enable_indexscan = off;
SET enable_bitmapscan = off;
SELECT count(*), min(id), max(id) FROM shapes WHERE code = 'C42';
SELECT count(*), sum(id) FROM shapes WHERE tags @> ARRAY['t3', 't5'];
SELECT count(*), sum(id) FROM shapes WHERE attrs @> '{"kind": "b", "n": 7}';
SELECT count(*), sum(id) FROM shapes WHERE area && box(point(10, 10), point(20, 20));
SELECT count(*), sum(id) FROM shapes WHERE span @> 1500;
SELECT count(*), min(id), max(id) FROM shapes WHERE seen BETWEEN '2025-02-01' AND '2025-02-03';
RESET ALL;
SELECT bt_index_check('ledger_grp_idx', true), bt_index_check('shapes_pkey', true);
SELECT gin_index_check('shapes_tags_gin'), gin_index_check('shapes_attrs_gin');

-- VACUUM FREEZE, then a crash.
VACUUM (FREEZE) ledger;
SELECT relfrozenxid::text, age(relfrozenxid), relallvisible, relallfrozen, relpages, reltuples
FROM pg_class WHERE relname = 'ledger';
SELECT * FROM pg_visibility_map_summary('ledger');
INSERT INTO crashes VALUES (3, 'after a freeze');

--@ restart immediate

SELECT * FROM crashes ORDER BY n;
SELECT relfrozenxid::text, age(relfrozenxid), relallvisible, relallfrozen, relpages
FROM pg_class WHERE relname = 'ledger';
SELECT * FROM pg_visibility_map_summary('ledger');
SELECT count(*) FROM pg_check_frozen('ledger');
SELECT count(*), sum(amount) FROM ledger;
SELECT pg_current_xact_id();
-- frozen rows and new ones side by side
INSERT INTO ledger VALUES (6000, 6, 60.00, 'post freeze');
SELECT id, grp, amount, note, xmin, ctid FROM ledger WHERE id >= 5000 ORDER BY id;

-- A clean stop that waits for clients, after undoing ALTER SYSTEM.
ALTER SYSTEM RESET ALL;
SHOW work_mem;

--@ restart smart

SHOW work_mem;
SHOW random_page_cost;
SELECT count(*) FROM pg_file_settings WHERE sourcefile LIKE '%postgresql.auto.conf';
SELECT * FROM crashes ORDER BY n;
SELECT count(*), sum(id) FROM bulk;
SELECT count(*), sum(amount) FROM ledger;
SELECT count(*), sum(id) FROM shapes;
SELECT id, label FROM tickets ORDER BY id;
SELECT nextval('ticket_seq');
SELECT pg_current_xact_id();
