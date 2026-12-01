-- Several sessions on the same small tables: what each one sees, what it
-- may do, and what it keeps to itself.
--
-- No statement here ever waits for another session.  Conflicts are made to
-- surface at once: NOWAIT, SKIP LOCKED, pg_try_advisory_*, or an error in a
-- snapshot isolation level after the other session has already committed.
--
-- Sessions: main (superuser, the observer), a, b, c (superuser),
-- al (alice) and bo (bob).

CREATE TABLE acct (
    id      int PRIMARY KEY,
    owner   text NOT NULL,
    balance numeric(10,2) NOT NULL
);
INSERT INTO acct
SELECT g, (ARRAY['ann', 'ben', 'cat', 'dan'])[1 + g % 4], 100 * g + (g * 37) % 100
FROM generate_series(1, 8) g;

CREATE TABLE child (id int PRIMARY KEY, acct_id int NOT NULL REFERENCES acct);

CREATE TABLE oncall (doctor text PRIMARY KEY, on_duty boolean NOT NULL);
INSERT INTO oncall VALUES ('alice', true), ('bob', true);

CREATE TABLE ver (id int PRIMARY KEY, v int NOT NULL);
INSERT INTO ver VALUES (1, 10), (2, 20);

-- Who holds which lock on the test's own objects, without process IDs.
CREATE VIEW held_locks AS
SELECT s.application_name AS session, l.locktype, c.relname AS rel,
       l.page, l.tuple, l.transactionid::text AS xid,
       l.classid::int AS classid, l.objid::bigint AS objid, l.objsubid,
       l.mode, l.granted
FROM pg_locks l
LEFT JOIN pg_stat_activity s ON s.pid = l.pid
LEFT JOIN pg_class c ON c.oid = l.relation
WHERE l.pid IS DISTINCT FROM pg_backend_pid()
  AND l.locktype <> 'virtualxid'
  AND (l.relation IS NULL OR c.relnamespace = 'public'::regnamespace)
ORDER BY 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11;

CREATE VIEW sessions AS
SELECT application_name AS session, usename, state,
       backend_xid::text AS xid, backend_xmin::text AS xmin
FROM pg_stat_activity
WHERE backend_type = 'client backend' AND pid <> pg_backend_pid()
ORDER BY 1;

SELECT id, owner, balance, xmin, xmax, ctid FROM acct ORDER BY id;

-- READ COMMITTED: every statement sees what was committed before it began.
--@ session a
BEGIN;
SELECT current_setting('transaction_isolation');
SELECT id, balance FROM acct WHERE id <= 3 ORDER BY id;
--@ session b
UPDATE acct SET balance = balance + 1000 WHERE id = 1;
INSERT INTO acct VALUES (9, 'eve', 990);
--@ session a
-- a non-repeatable read and a phantom
SELECT id, balance FROM acct WHERE id <= 3 ORDER BY id;
SELECT count(*), sum(balance) FROM acct;
COMMIT;

-- REPEATABLE READ: the snapshot is taken by the first query, not by BEGIN.
--@ session a
BEGIN ISOLATION LEVEL REPEATABLE READ;
--@ session b
UPDATE acct SET balance = balance - 50 WHERE id = 2;
--@ session a
SELECT id, balance FROM acct WHERE id IN (1, 2, 9) ORDER BY id;
--@ session b
UPDATE acct SET balance = balance - 50 WHERE id = 2;
DELETE FROM acct WHERE id = 9;
--@ session main
SELECT * FROM sessions;
--@ session a
SELECT id, balance FROM acct WHERE id IN (1, 2, 9) ORDER BY id;
SELECT count(*), sum(balance) FROM acct;
-- a row nobody else touched may be updated
UPDATE acct SET balance = balance + 1 WHERE id = 3 RETURNING id, balance;
-- one that was changed since the snapshot may not
--@ error 40001
UPDATE acct SET balance = balance + 1 WHERE id = 2;
--@ error 25P02
SELECT 1;
COMMIT;
SELECT id, balance FROM acct WHERE id IN (2, 3, 9) ORDER BY id;

-- SERIALIZABLE: a write skew.  Each doctor checks that the other is on
-- duty, and each goes off duty.
--@ session a
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT count(*) FROM oncall WHERE on_duty;
--@ session b
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT count(*) FROM oncall WHERE on_duty;
--@ session a
UPDATE oncall SET on_duty = false WHERE doctor = 'alice';
--@ session b
UPDATE oncall SET on_duty = false WHERE doctor = 'bob';
--@ session main
SELECT * FROM held_locks;
--@ session a
COMMIT;
--@ session b
--@ error 40001
COMMIT;
--@ session main
SELECT * FROM oncall ORDER BY doctor;

-- Read-only and deferrable transactions.
--@ session c
BEGIN ISOLATION LEVEL SERIALIZABLE READ ONLY DEFERRABLE;
SELECT current_setting('transaction_isolation'), current_setting('transaction_read_only'),
       current_setting('transaction_deferrable');
SELECT doctor, on_duty FROM oncall ORDER BY doctor;
--@ error 25006
UPDATE oncall SET on_duty = true;
ROLLBACK;
BEGIN READ ONLY;
SELECT count(*) FROM acct;
--@ error 25001
SET TRANSACTION READ WRITE;
ROLLBACK;
BEGIN;
SELECT 1;
--@ error 25001
SET TRANSACTION ISOLATION LEVEL SERIALIZABLE;
ROLLBACK;
SET default_transaction_read_only = on;
--@ error 25006
INSERT INTO oncall VALUES ('carl', true);
RESET default_transaction_read_only;
INSERT INTO oncall VALUES ('carl', true);

-- DDL that is not committed is seen by nobody else.
--@ session a
BEGIN;
CREATE TABLE draft (x int);
INSERT INTO draft VALUES (1), (2);
ALTER TABLE acct ADD COLUMN note text;
SELECT count(*) FROM draft;
--@ session b
SELECT relname FROM pg_class WHERE relname IN ('draft', 'acct') ORDER BY relname;
SELECT attname FROM pg_attribute WHERE attrelid = 'acct'::regclass AND attnum > 0 ORDER BY attnum;
--@ error 42P01
SELECT * FROM draft;
BEGIN;
--@ error 55P03
LOCK TABLE acct IN ACCESS SHARE MODE NOWAIT;
ROLLBACK;
--@ session main
SELECT * FROM held_locks;
--@ session a
ROLLBACK;
--@ session b
--@ error 42P01
SELECT * FROM draft;
SELECT attname FROM pg_attribute WHERE attrelid = 'acct'::regclass AND attnum > 0 ORDER BY attnum;

-- Savepoints: what a subtransaction did is gone when it rolls back, and
-- nobody outside saw it in the meantime.
--@ session a
BEGIN;
INSERT INTO acct VALUES (20, 'sp', 1);
SAVEPOINT s1;
INSERT INTO acct VALUES (21, 'sp', 2);
SAVEPOINT s2;
UPDATE acct SET balance = balance + 10 WHERE id = 20;
SELECT id, balance, xmin = (SELECT xmin FROM acct WHERE id = 21) AS same_xmin
FROM acct WHERE id >= 20 ORDER BY id;
--@ session b
SELECT id FROM acct WHERE id >= 20 ORDER BY id;
--@ session main
SELECT session, locktype, rel, mode, granted FROM held_locks WHERE session = 'a';
SELECT count(*) FROM held_locks WHERE session = 'a' AND locktype = 'transactionid';
--@ session a
ROLLBACK TO SAVEPOINT s1;
SELECT id, balance FROM acct WHERE id >= 20 ORDER BY id;
INSERT INTO acct VALUES (22, 'sp', 3);
SAVEPOINT s3;
--@ error 23505
INSERT INTO acct VALUES (20, 'dup', 4);
ROLLBACK TO s3;
RELEASE SAVEPOINT s1;
--@ error 3B001
ROLLBACK TO s2;
--@ error 25P02
SELECT 1;
ROLLBACK;
BEGIN;
INSERT INTO acct VALUES (20, 'sp', 1);
SAVEPOINT s1;
INSERT INTO acct VALUES (22, 'sp', 3);
RELEASE s1;
COMMIT;
--@ session b
SELECT id, owner, balance, xmin::text::int - (SELECT min(xmin::text::int) FROM acct WHERE id >= 20) AS rel_xmin
FROM acct WHERE id >= 20 ORDER BY id;

-- Row locks.
--@ session b
BEGIN;
SELECT id FROM acct WHERE id IN (1, 2) ORDER BY id FOR UPDATE;
--@ session a
--@ error 55P03
SELECT id FROM acct WHERE id = 1 FOR UPDATE NOWAIT;
--@ error 55P03
SELECT id FROM acct WHERE id = 2 FOR KEY SHARE NOWAIT;
SELECT id FROM acct ORDER BY id LIMIT 3 FOR UPDATE SKIP LOCKED;
SELECT id, balance FROM acct WHERE id <= 2 ORDER BY id;
--@ session main
SELECT id, xmax = (SELECT backend_xid FROM pg_stat_activity WHERE application_name = 'b') AS locked_by_b
FROM acct WHERE id <= 5 ORDER BY id;
--@ session b
COMMIT;

-- FOR SHARE taken by two sessions at once; FOR KEY SHARE fits beside it.
--@ session b
BEGIN;
SELECT id FROM acct WHERE id = 4 FOR SHARE;
--@ session c
BEGIN;
SELECT id FROM acct WHERE id = 4 FOR SHARE;
--@ session a
--@ error 55P03
SELECT id FROM acct WHERE id = 4 FOR UPDATE NOWAIT;
--@ error 55P03
SELECT id FROM acct WHERE id = 4 FOR NO KEY UPDATE NOWAIT;
SELECT id FROM acct WHERE id = 4 FOR KEY SHARE NOWAIT;
SELECT id FROM acct WHERE id = 4 FOR SHARE NOWAIT;
--@ session main
SELECT m.mode, count(*) FROM acct, pg_get_multixact_members(acct.xmax) m
WHERE acct.id = 4 GROUP BY m.mode ORDER BY m.mode;
--@ session b
COMMIT;
--@ session c
COMMIT;

-- A non-key update leaves the key free for foreign key checks.
--@ session b
BEGIN;
UPDATE acct SET balance = balance + 1 WHERE id = 5;
--@ session a
INSERT INTO child VALUES (1, 5);
--@ error 55P03
SELECT id FROM acct WHERE id = 5 FOR SHARE NOWAIT;
SELECT id FROM acct WHERE id = 5 FOR KEY SHARE NOWAIT;
--@ session b
COMMIT;
-- A key update does not.
BEGIN;
UPDATE acct SET id = 60 WHERE id = 6;
--@ session a
--@ error 55P03
SELECT id FROM acct WHERE id = 6 FOR KEY SHARE NOWAIT;
--@ error 23503
INSERT INTO child VALUES (2, 60);
--@ session b
ROLLBACK;

-- Table locks.
--@ session b
BEGIN;
LOCK TABLE acct IN SHARE MODE;
--@ session c
BEGIN;
LOCK TABLE acct IN SHARE MODE NOWAIT;
--@ session a
BEGIN;
--@ error 55P03
LOCK TABLE acct IN ROW EXCLUSIVE MODE NOWAIT;
ROLLBACK;
--@ session main
SELECT * FROM held_locks;
--@ session b
COMMIT;
--@ session c
COMMIT;

-- Advisory locks.
--@ session a
SELECT pg_try_advisory_lock(42), pg_try_advisory_lock(7, 1), pg_try_advisory_lock_shared(43);
--@ session b
SELECT pg_try_advisory_lock(42), pg_try_advisory_lock(7, 1), pg_try_advisory_lock_shared(43);
BEGIN;
SELECT pg_try_advisory_xact_lock(44);
--@ session a
SELECT pg_try_advisory_xact_lock(44), pg_try_advisory_lock(43);
--@ session main
SELECT * FROM held_locks;
--@ session b
COMMIT;
--@ session a
SELECT pg_try_advisory_xact_lock(44);
SELECT pg_advisory_unlock(7, 1), pg_advisory_unlock(7, 1);
--@ session b
SELECT pg_try_advisory_lock(7, 1);
SELECT pg_try_advisory_lock(42);

-- Temporary tables are private, and go with their session.
--@ session a
CREATE TEMP TABLE scratch (k int, v text);
INSERT INTO scratch VALUES (1, 'a1'), (2, 'a2');
CREATE TEMP TABLE gone_at_commit (k int) ON COMMIT DROP;
SELECT * FROM scratch ORDER BY k;
--@ session b
--@ error 42P01
SELECT * FROM scratch;
CREATE TEMP TABLE scratch (k int);
INSERT INTO scratch VALUES (100);
SELECT * FROM scratch;
--@ session main
SELECT count(*) FROM pg_class WHERE relname = 'scratch' AND relpersistence = 't';
SELECT count(*) FROM pg_class WHERE relname = 'gone_at_commit';
--@ disconnect a
--@ session main
SELECT * FROM held_locks;
SELECT count(*) FROM pg_class WHERE relname = 'scratch' AND relpersistence = 't';
--@ session b
SELECT pg_try_advisory_lock(42), pg_try_advisory_lock_shared(43);
SELECT pg_advisory_unlock_all();
--@ session a
--@ error 42P01
SELECT * FROM scratch;
SELECT pg_try_advisory_xact_lock(44);

-- Settings belong to the session, and follow the transaction.
--@ session a
SHOW work_mem;
SET work_mem = '8MB';
--@ session b
SHOW work_mem;
--@ session a
BEGIN;
SET LOCAL work_mem = '16MB';
SHOW work_mem;
COMMIT;
SHOW work_mem;
BEGIN;
SET work_mem = '32MB';
ROLLBACK;
SHOW work_mem;
BEGIN;
SET search_path = pg_catalog, public;
SAVEPOINT p;
SET search_path = nowhere;
ROLLBACK TO p;
SHOW search_path;
SET TIME ZONE 'Asia/Tokyo';
COMMIT;
SHOW search_path;
SELECT timestamptz '2025-06-01 12:00:00+00';
SET LOCAL work_mem = '64MB';
SELECT set_config('work_mem', '1MB', true), current_setting('work_mem');
SELECT set_config('myapp.tenant', '17', false), current_setting('myapp.tenant');
--@ session b
SELECT current_setting('myapp.tenant', true);
--@ error 42704
SELECT current_setting('myapp.nope');
--@ session a
SELECT name, setting, source FROM pg_settings
WHERE name IN ('work_mem', 'search_path', 'TimeZone') ORDER BY name;
RESET ALL;
SELECT current_setting('work_mem'), current_setting('search_path'), current_setting('TimeZone');

-- Prepared statements and cursors belong to their session too.
--@ session a
PREPARE get_acct(int) AS SELECT id, owner, balance FROM acct WHERE id = $1;
PREPARE all_acct AS SELECT * FROM acct ORDER BY id LIMIT 2;
EXECUTE get_acct(3);
EXECUTE all_acct;
SELECT name, statement, parameter_types::text, result_types::text, from_sql
FROM pg_prepared_statements ORDER BY name;
--@ session b
--@ error 26000
EXECUTE get_acct(3);
SELECT count(*) FROM pg_prepared_statements;
ALTER TABLE acct ADD COLUMN flag boolean NOT NULL DEFAULT false;
--@ session a
EXECUTE get_acct(3);
--@ error 0A000
EXECUTE all_acct;
DEALLOCATE get_acct;
--@ error 26000
EXECUTE get_acct(3);
DEALLOCATE ALL;
--@ session b
ALTER TABLE acct DROP COLUMN flag;

--@ session a
BEGIN;
DECLARE c SCROLL CURSOR FOR SELECT id, balance FROM acct ORDER BY id;
FETCH 2 FROM c;
FETCH NEXT FROM c;
FETCH PRIOR FROM c;
FETCH ABSOLUTE 5 FROM c;
FETCH RELATIVE -2 FROM c;
MOVE LAST IN c;
FETCH BACKWARD 2 FROM c;
--@ session b
UPDATE acct SET balance = 1 WHERE id = 1;
--@ error 34000
FETCH 1 FROM c;
--@ session a
FETCH FIRST FROM c;
SELECT balance FROM acct WHERE id = 1;
MOVE FORWARD ALL IN c;
FETCH PRIOR FROM c;
DECLARE f NO SCROLL CURSOR FOR SELECT id FROM acct ORDER BY id;
FETCH 2 FROM f;
DECLARE h CURSOR WITH HOLD FOR SELECT id, owner FROM acct WHERE id > 2 ORDER BY id;
FETCH 1 FROM h;
SELECT name, statement, is_holdable, is_binary, is_scrollable FROM pg_cursors ORDER BY name;
--@ error 55000
FETCH BACKWARD 1 FROM f;
ROLLBACK;
BEGIN;
DECLARE h CURSOR WITH HOLD FOR SELECT id, owner FROM acct WHERE id > 2 ORDER BY id;
FETCH 1 FROM h;
COMMIT;
FETCH 2 FROM h;
SELECT name, is_holdable FROM pg_cursors ORDER BY name;
--@ session b
--@ error 34000
FETCH 1 FROM h;
--@ session a
CLOSE h;
--@ error 34000
CLOSE h;

-- LISTEN and NOTIFY.
--@ session a
LISTEN jobs;
--@ session b
NOTIFY jobs, 'one';
--@ session a
SELECT 'after one';
--@ session b
BEGIN;
NOTIFY jobs, 'two';
SELECT pg_notify('jobs', 'three');
ROLLBACK;
--@ session a
SELECT 'after a rollback';
--@ session b
BEGIN;
NOTIFY jobs, 'four';
NOTIFY jobs, 'four';
SELECT pg_notify('jobs', 'five');
NOTIFY other_channel, 'not for a';
COMMIT;
--@ session a
SELECT 'after four and five';
BEGIN;
SELECT 'in a transaction';
--@ session b
NOTIFY jobs, 'six';
--@ session a
SELECT 'still in it';
COMMIT;
LISTEN mine;
NOTIFY mine, 'to myself';
SELECT pg_listening_channels() ORDER BY 1;
UNLISTEN *;
--@ session b
NOTIFY jobs, 'seven';
--@ session a
SELECT 'nobody listens';

-- Roles: privileges, row-level security, SET ROLE.
--@ session main
CREATE ROLE alice LOGIN;
CREATE ROLE bob LOGIN;
CREATE ROLE staff NOLOGIN;
GRANT staff TO alice;
ALTER ROLE alice SET work_mem = '2MB';
CREATE TABLE notes (
    id     int PRIMARY KEY,
    author text NOT NULL DEFAULT current_user,
    body   text NOT NULL
);
INSERT INTO notes VALUES (1, 'alice', 'a first'), (2, 'bob', 'b first'),
                         (3, 'alice', 'a second'), (4, 'staff', 'shared');
GRANT SELECT, INSERT ON notes TO staff;
GRANT SELECT ON notes TO bob;
GRANT SELECT (id, owner) ON acct TO alice;
ALTER TABLE notes ENABLE ROW LEVEL SECURITY;
CREATE POLICY own ON notes USING (author = current_user);
CREATE POLICY staff_add ON notes FOR INSERT TO staff WITH CHECK (author = current_user);
--@ session al user=alice
SELECT current_user, session_user, current_setting('work_mem');
SELECT * FROM notes ORDER BY id;
INSERT INTO notes (id, body) VALUES (10, 'from alice') RETURNING *;
--@ error 42501
INSERT INTO notes VALUES (11, 'bob', 'forged');
--@ error 42501
UPDATE notes SET body = 'changed';
SELECT id, owner FROM acct ORDER BY id LIMIT 3;
--@ error 42501
SELECT balance FROM acct;
--@ error 42501
CREATE TABLE mine (x int);
--@ error 42501
SET ROLE bob;
SET ROLE staff;
SELECT current_user, session_user;
SELECT * FROM notes ORDER BY id;
RESET ROLE;
--@ session bo user=bob
SELECT * FROM notes ORDER BY id;
--@ error 42501
INSERT INTO notes (id, body) VALUES (12, 'from bob');
--@ error 42501
SELECT count(*) FROM acct;
--@ session main
GRANT SELECT ON acct TO bob;
--@ session bo
SELECT count(*) FROM acct;
--@ session main
REVOKE SELECT ON acct FROM bob;
--@ session bo
--@ error 42501
SELECT count(*) FROM acct;
--@ session main
SELECT * FROM sessions;
SET ROLE alice;
SELECT current_user, session_user;
SELECT * FROM notes ORDER BY id;
RESET ROLE;
SELECT * FROM notes ORDER BY id;
SELECT has_table_privilege('bob', 'notes', 'INSERT'), has_table_privilege('alice', 'notes', 'INSERT'),
       has_column_privilege('alice', 'acct', 'balance', 'SELECT'), pg_has_role('alice', 'staff', 'MEMBER');

-- Row versions: an UPDATE in an open transaction leaves two, and who sees
-- which depends on who asks.
--@ session main
SELECT ctid, xmin, xmax, * FROM ver ORDER BY id;
--@ session a
BEGIN;
UPDATE ver SET v = 11 WHERE id = 1;
SELECT ctid, xmin, xmax, * FROM ver ORDER BY id;
--@ session b
SELECT ctid, xmin, xmax, * FROM ver ORDER BY id;
--@ session main
SELECT pg_xact_status(backend_xid::text::xid8) FROM pg_stat_activity WHERE application_name = 'a';
--@ session a
UPDATE ver SET v = 12 WHERE id = 1;
SELECT ctid, xmin, xmax, cmin, * FROM ver ORDER BY id;
COMMIT;
--@ session b
SELECT ctid, xmin, xmax, * FROM ver ORDER BY id;
--@ session a
BEGIN;
DELETE FROM ver WHERE id = 2;
--@ session b
SELECT ctid, xmin, xmax, * FROM ver ORDER BY id;
--@ session a
ROLLBACK;
--@ session b
SELECT ctid, xmin, xmax, * FROM ver ORDER BY id;
SELECT pg_xact_status(xmax::text::xid8) FROM ver WHERE id = 2;
SELECT pg_xact_status(xmin::text::xid8) FROM ver WHERE id = 1;

--@ session main
SELECT * FROM held_locks;
SELECT * FROM sessions;
SELECT id, owner, balance FROM acct ORDER BY id;
SELECT * FROM child ORDER BY id;
