-- Sessions that wait for each other: table lock modes, the lock queue, DDL
-- behind an open reader, NOWAIT and timeouts, sessions killed by a timeout,
-- row locks and multixacts, advisory locks, deadlocks, and ending a wait
-- from outside.
--
-- Sessions: main (superuser, the observer), a, b, c, d, e (superuser),
-- al (alice) and bo (bob).
--
-- A statement that another session's step releases is sent with --@ async
-- and collected with --@ await.  A statement that ends by itself (a lock or
-- statement timeout, a deadlock victim, a wait ended by a session timeout)
-- is sent normally: the runner waits for its answer, so nothing here
-- depends on how long a timeout takes.  Sessions are only looked at while
-- every one of them is either idle or waiting.

CREATE TABLE t (id int PRIMARY KEY, v int NOT NULL);
INSERT INTO t SELECT g, g * 10 FROM generate_series(1, 6) g;
CREATE TABLE u (id int PRIMARY KEY, v int NOT NULL);
INSERT INTO u VALUES (1, 100), (2, 200), (3, 300);
CREATE TABLE r (id int PRIMARY KEY, note text);
INSERT INTO r SELECT g, 'row ' || g FROM generate_series(1, 6) g;

-- Who holds or waits for which lock, by session name.
CREATE VIEW locks AS
SELECT s.application_name AS session, l.locktype, l.relation::regclass AS rel,
       l.page, l.tuple, l.transactionid::text AS xid,
       l.classid::int AS classid, l.objid::bigint AS objid, l.objsubid,
       l.mode, l.granted
FROM pg_locks l
JOIN pg_stat_activity s ON s.pid = l.pid
WHERE s.backend_type = 'client backend'
  AND s.application_name NOT IN ('main', 'runner')
  AND l.locktype <> 'virtualxid'
ORDER BY 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11;

-- What each session is doing, what it waits for, and who it waits for.
CREATE VIEW waits AS
SELECT w.application_name AS session, w.state,
       CASE WHEN w.state = 'active' THEN w.wait_event_type END AS wait_event_type,
       CASE WHEN w.state = 'active' THEN w.wait_event END AS wait_event,
       ARRAY(SELECT b.application_name FROM pg_stat_activity b
             WHERE b.pid = ANY (pg_blocking_pids(w.pid)) ORDER BY 1) AS blocked_by
FROM pg_stat_activity w
WHERE w.backend_type = 'client backend'
  AND w.application_name NOT IN ('main', 'runner')
ORDER BY 1;

-- Try every table lock mode without waiting; '.' is granted, 'W' would wait.
CREATE FUNCTION try_all_modes(rel regclass) RETURNS text
LANGUAGE plpgsql AS $$
DECLARE
    m text;
    res text := '';
BEGIN
    FOREACH m IN ARRAY ARRAY['ACCESS SHARE', 'ROW SHARE', 'ROW EXCLUSIVE',
                             'SHARE UPDATE EXCLUSIVE', 'SHARE',
                             'SHARE ROW EXCLUSIVE', 'EXCLUSIVE', 'ACCESS EXCLUSIVE'] LOOP
        BEGIN
            EXECUTE format('LOCK TABLE %s IN %s MODE NOWAIT', rel, m);
            res := res || '.';
            RAISE EXCEPTION 'undo' USING ERRCODE = 'P0001';
        EXCEPTION
            WHEN lock_not_available THEN res := res || 'W';
            WHEN raise_exception THEN NULL;
        END;
    END LOOP;
    RETURN res;
END
$$;

-- ---------------------------------------------------------------------
-- The conflict table of the eight table lock modes.  a holds one mode, b
-- tries all eight (in the order AS RS RX SUX S SRX X AX).
--@ session a
BEGIN;
LOCK TABLE t IN ACCESS SHARE MODE;
--@ session b
SELECT 'ACCESS SHARE' AS held, try_all_modes('t');
--@ session a
ROLLBACK;
BEGIN;
LOCK TABLE t IN ROW SHARE MODE;
--@ session b
SELECT 'ROW SHARE' AS held, try_all_modes('t');
--@ session a
ROLLBACK;
BEGIN;
LOCK TABLE t IN ROW EXCLUSIVE MODE;
--@ session b
SELECT 'ROW EXCLUSIVE' AS held, try_all_modes('t');
--@ session a
ROLLBACK;
BEGIN;
LOCK TABLE t IN SHARE UPDATE EXCLUSIVE MODE;
--@ session b
SELECT 'SHARE UPDATE EXCLUSIVE' AS held, try_all_modes('t');
--@ session a
ROLLBACK;
BEGIN;
LOCK TABLE t IN SHARE MODE;
--@ session b
SELECT 'SHARE' AS held, try_all_modes('t');
--@ session a
ROLLBACK;
BEGIN;
LOCK TABLE t IN SHARE ROW EXCLUSIVE MODE;
--@ session b
SELECT 'SHARE ROW EXCLUSIVE' AS held, try_all_modes('t');
--@ session a
ROLLBACK;
BEGIN;
LOCK TABLE t IN EXCLUSIVE MODE;
--@ session b
SELECT 'EXCLUSIVE' AS held, try_all_modes('t');
--@ session a
ROLLBACK;
BEGIN;
LOCK TABLE t IN ACCESS EXCLUSIVE MODE;
--@ session b
SELECT 'ACCESS EXCLUSIVE' AS held, try_all_modes('t');
--@ session a
-- a session never conflicts with itself
SELECT 'own' AS held, try_all_modes('t');
SELECT * FROM locks WHERE rel = 't'::regclass;
ROLLBACK;

-- The same table, waiting for real: ANALYZE holds SHARE UPDATE EXCLUSIVE,
-- which a second VACUUM or ANALYZE must wait for but a writer need not.
--@ session a
BEGIN;
ANALYZE t;
--@ session b
--@ async
VACUUM t;
--@ session c
--@ async
UPDATE t SET v = v + 1 WHERE id = 6 RETURNING id, v;
--@ await c
--@ session d
VACUUM (SKIP_LOCKED) t;
--@ session main
SELECT * FROM locks;
SELECT * FROM waits;
--@ session a
COMMIT;
--@ await b

-- ---------------------------------------------------------------------
-- The lock queue is first come, first served: a waiting ACCESS EXCLUSIVE
-- request makes readers that come after it wait too, though they do not
-- conflict with anything granted.
--@ session a
BEGIN;
SELECT id, v FROM t WHERE id <= 2 ORDER BY id;
--@ session b
--@ async
ALTER TABLE t ADD COLUMN note text DEFAULT 'new';
--@ session c
--@ async
SELECT * FROM t WHERE id = 3;
--@ session main
SELECT * FROM locks;
SELECT * FROM waits;
--@ session a
-- a already holds its lock: reading again does not queue
SELECT count(*) FROM t;
COMMIT;
--@ await b
--@ await c

-- Several waiters, released in queue order as far as their modes allow.
--@ session a
BEGIN;
LOCK TABLE u IN ACCESS EXCLUSIVE MODE;
--@ session b
BEGIN;
--@ async
UPDATE u SET v = v + 1 WHERE id = 1;
--@ session c
--@ async
CREATE INDEX u_v_idx ON u (v);
--@ session d
--@ async
SELECT id, v FROM u ORDER BY id;
--@ session main
SELECT * FROM waits;
SELECT * FROM locks WHERE rel = 'u'::regclass;
--@ session a
COMMIT;
-- b's ROW EXCLUSIVE is granted, c's SHARE now waits for b, and d's
-- ACCESS SHARE conflicts with neither
--@ await b
--@ await d
--@ session main
SELECT * FROM waits;
SELECT * FROM locks WHERE rel = 'u'::regclass;
--@ session b
COMMIT;
--@ await c
--@ session main
SELECT id, v FROM u ORDER BY id;

-- ---------------------------------------------------------------------
-- DDL behind an open reader.
CREATE TABLE scratch (x int);
INSERT INTO scratch VALUES (1), (2);
--@ session a
BEGIN;
SELECT count(*) FROM scratch;
--@ session b
--@ async
TRUNCATE scratch;
--@ session c
--@ async
DROP TABLE scratch;
--@ session main
SELECT * FROM waits;
--@ session a
SELECT x FROM scratch ORDER BY x;
COMMIT;
--@ await b
--@ await c
--@ session main
SELECT to_regclass('scratch');

-- VACUUM FULL waits for a reader of the table.
--@ session a
BEGIN;
SELECT v FROM u WHERE id = 2;
--@ session b
--@ async
VACUUM FULL u;
--@ session main
SELECT * FROM waits;
--@ session a
COMMIT;
--@ await b
--@ session main
SELECT ctid, id, v FROM u ORDER BY id;

-- CREATE INDEX (SHARE) does not wait for a reader, only for a writer.
--@ session a
BEGIN;
SELECT count(*) FROM t;
--@ session b
CREATE INDEX t_v_idx ON t (v);
--@ session a
UPDATE t SET v = v + 1 WHERE id = 1;
--@ session b
--@ async
CREATE INDEX t_v_id_idx ON t (v, id);
--@ session main
SELECT * FROM waits;
--@ session a
COMMIT;
--@ await b

-- CREATE INDEX CONCURRENTLY does not wait for a reader's lock either, but
-- it does wait for every transaction whose snapshot is older than the
-- index.  A transaction that has only taken a lock has no snapshot; a
-- REPEATABLE READ one keeps its first.  (After a SELECT, a READ COMMITTED
-- transaction has none either, but only under the simple protocol: an
-- extended-protocol portal keeps its snapshot until it is closed.)
--@ session a
BEGIN;
LOCK TABLE t IN ACCESS SHARE MODE;
--@ session b
CREATE INDEX CONCURRENTLY t_note_idx ON t (note);
--@ session a
COMMIT;
BEGIN ISOLATION LEVEL REPEATABLE READ;
SELECT count(*) FROM u;
--@ session b
--@ async
CREATE INDEX CONCURRENTLY t_id_inc_idx ON t (id) INCLUDE (v);
--@ session main
SELECT * FROM waits;
SELECT c.relname, i.indisvalid, i.indisready
FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid
WHERE i.indrelid = 't'::regclass ORDER BY 1;
--@ session a
COMMIT;
--@ await b
--@ session main
SELECT c.relname, i.indisvalid, i.indisready
FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid
WHERE i.indrelid = 't'::regclass ORDER BY 1;

-- ---------------------------------------------------------------------
-- NOWAIT, lock_timeout and statement_timeout.
--@ session a
BEGIN;
SELECT id, v FROM t WHERE id = 1 FOR UPDATE;
LOCK TABLE u IN SHARE MODE;
--@ session b
BEGIN;
--@ error 55P03
LOCK TABLE u IN ROW EXCLUSIVE MODE NOWAIT;
ROLLBACK;
--@ error 55P03
SELECT id FROM t WHERE id = 1 FOR UPDATE NOWAIT;
-- SKIP LOCKED passes the row by instead
SELECT id FROM t WHERE id <= 2 ORDER BY id FOR UPDATE SKIP LOCKED;
SET lock_timeout = '100ms';
--@ error 55P03
UPDATE t SET v = 0 WHERE id = 1;
--@ error 55P03
SELECT id FROM t WHERE id = 1 FOR SHARE;
--@ error 55P03
UPDATE u SET v = 0 WHERE id = 1;
SET lock_timeout = '10s';
SET statement_timeout = '100ms';
--@ error 57014
DELETE FROM t WHERE id = 1;
--@ error 57014
SELECT id FROM t WHERE id = 1 FOR NO KEY UPDATE;
BEGIN;
SELECT count(*) FROM u;
--@ error 57014
LOCK TABLE u;
--@ error 25P02
SELECT 1;
ROLLBACK;
RESET statement_timeout;
RESET lock_timeout;
--@ session a
ROLLBACK;

-- A session that sits idle in its transaction too long is ended, and what
-- waited for its locks goes ahead.  Its next statement finds the
-- connection closed.
--@ session a
SET idle_in_transaction_session_timeout = '200ms';
BEGIN;
UPDATE t SET v = v + 1000 WHERE id = 2;
--@ session b
UPDATE t SET v = v + 1 WHERE id = 2 RETURNING id, v;
--@ session a
--@ error 25P03
SELECT 1;
--@ session main
SELECT * FROM waits;
SELECT id, v FROM t WHERE id = 2;

-- transaction_timeout ends a session whose transaction runs too long,
-- whether it is idle (a) or itself waiting (b).
--@ session a
SET transaction_timeout = '300ms';
BEGIN;
LOCK TABLE u IN EXCLUSIVE MODE;
--@ session b
SELECT id, v FROM u ORDER BY id FOR SHARE;
--@ session a
--@ error 25P04
COMMIT;
--@ session c
BEGIN;
LOCK TABLE u IN EXCLUSIVE MODE;
--@ session b
SET transaction_timeout = '300ms';
BEGIN;
--@ error 25P04
UPDATE u SET v = v + 1 WHERE id = 3;
--@ session c
COMMIT;
--@ session b
SHOW transaction_timeout;
--@ session main
SELECT * FROM waits;

-- ---------------------------------------------------------------------
-- Row locks: who waits for whom.  a locks rows 1 to 4 in one mode; b, c, d
-- and e then ask for one of them each, in the modes KEY SHARE, SHARE,
-- NO KEY UPDATE and UPDATE.
--@ session a
BEGIN;
SELECT id FROM r WHERE id <= 4 ORDER BY id FOR KEY SHARE;
--@ session b
--@ async
SELECT id FROM r WHERE id = 1 FOR KEY SHARE;
--@ session c
--@ async
SELECT id FROM r WHERE id = 2 FOR SHARE;
--@ session d
--@ async
SELECT id FROM r WHERE id = 3 FOR NO KEY UPDATE;
--@ session e
--@ async
SELECT id FROM r WHERE id = 4 FOR UPDATE;
--@ session main
SELECT * FROM waits;
SELECT * FROM locks WHERE session IN ('a', 'e');
--@ session a
COMMIT;
--@ await b
--@ await c
--@ await d
--@ await e

--@ session a
BEGIN;
SELECT id FROM r WHERE id <= 4 ORDER BY id FOR SHARE;
--@ session b
--@ async
SELECT id FROM r WHERE id = 1 FOR KEY SHARE;
--@ session c
--@ async
SELECT id FROM r WHERE id = 2 FOR SHARE;
--@ session d
--@ async
SELECT id FROM r WHERE id = 3 FOR NO KEY UPDATE;
--@ session e
--@ async
SELECT id FROM r WHERE id = 4 FOR UPDATE;
--@ session main
SELECT * FROM waits;
--@ session a
COMMIT;
--@ await b
--@ await c
--@ await d
--@ await e

--@ session a
BEGIN;
SELECT id FROM r WHERE id <= 4 ORDER BY id FOR NO KEY UPDATE;
--@ session b
--@ async
SELECT id FROM r WHERE id = 1 FOR KEY SHARE;
--@ session c
--@ async
SELECT id FROM r WHERE id = 2 FOR SHARE;
--@ session d
--@ async
SELECT id FROM r WHERE id = 3 FOR NO KEY UPDATE;
--@ session e
--@ async
SELECT id FROM r WHERE id = 4 FOR UPDATE;
--@ session main
SELECT * FROM waits;
--@ session a
COMMIT;
--@ await b
--@ await c
--@ await d
--@ await e

--@ session a
BEGIN;
SELECT id FROM r WHERE id <= 4 ORDER BY id FOR UPDATE;
--@ session b
--@ async
SELECT id FROM r WHERE id = 1 FOR KEY SHARE;
--@ session c
--@ async
SELECT id FROM r WHERE id = 2 FOR SHARE;
--@ session d
--@ async
SELECT id FROM r WHERE id = 3 FOR NO KEY UPDATE;
--@ session e
--@ async
SELECT id FROM r WHERE id = 4 FOR UPDATE;
--@ session main
SELECT * FROM waits;
SELECT * FROM locks WHERE locktype <> 'relation';
--@ session a
COMMIT;
--@ await b
--@ await c
--@ await d
--@ await e

-- Several share lockers make a multixact.  An updater waits for the ones
-- that conflict with it, one after the other, and not for a key share.
--@ session main
CREATE EXTENSION pgrowlocks;
--@ session a
BEGIN;
SELECT id FROM r WHERE id = 5 FOR SHARE;
--@ session b
BEGIN;
SELECT id FROM r WHERE id = 5 FOR SHARE;
--@ session c
BEGIN;
SELECT id FROM r WHERE id = 5 FOR KEY SHARE;
--@ session main
SELECT locked_row, multi, xids, modes FROM pgrowlocks('r') ORDER BY locked_row;
SELECT id, xmax::text FROM r WHERE id = 5;
--@ session d
--@ async
UPDATE r SET note = 'by d' WHERE id = 5 RETURNING id, note;
--@ session main
SELECT * FROM waits;
--@ session a
COMMIT;
--@ session b
COMMIT;
--@ await d
--@ session main
SELECT locked_row, multi, xids, modes FROM pgrowlocks('r') ORDER BY locked_row;
--@ session c
SELECT id, note FROM r WHERE id = 5;
COMMIT;
--@ session main
SELECT locked_row, multi, xids, modes FROM pgrowlocks('r') ORDER BY locked_row;

-- A waiter behind a savepoint goes ahead when the savepoint is rolled
-- back, not when it is released.
--@ session a
BEGIN;
SAVEPOINT s1;
UPDATE r SET note = 'by a' WHERE id = 6;
--@ session b
--@ async
UPDATE r SET note = note || ', by b' WHERE id = 6 RETURNING id, note;
--@ session a
ROLLBACK TO SAVEPOINT s1;
--@ await b
--@ session a
SELECT id, note FROM r WHERE id = 6;
SAVEPOINT s2;
UPDATE r SET note = note || ', by a' WHERE id = 6;
RELEASE SAVEPOINT s2;
--@ session b
--@ async
UPDATE r SET note = note || ', by b again' WHERE id = 6 RETURNING id, note;
--@ session main
SELECT * FROM waits;
--@ session a
COMMIT;
--@ await b

-- ---------------------------------------------------------------------
-- Advisory locks.  A session lock is held until it is unlocked; waiters
-- queue as for any other lock.
--@ session a
SELECT pg_advisory_lock(42);
--@ session b
--@ async
SELECT pg_advisory_lock(42);
--@ session c
--@ async
SELECT pg_advisory_lock_shared(42);
--@ session main
SELECT * FROM locks WHERE locktype = 'advisory';
SELECT * FROM waits;
--@ session a
SELECT pg_advisory_unlock(42);
--@ await b
--@ session a
SELECT pg_advisory_unlock(42);
--@ session b
SELECT pg_advisory_unlock(42);
--@ await c
--@ session c
SELECT pg_advisory_unlock_shared(42);

-- Shared holders let each other in; an exclusive request waits for all.
--@ session a
SELECT pg_advisory_lock_shared(7, 8);
--@ session b
SELECT pg_advisory_lock_shared(7, 8);
--@ session c
--@ async
SELECT pg_advisory_lock(7, 8);
--@ session main
SELECT * FROM locks WHERE locktype = 'advisory';
--@ session a
SELECT pg_advisory_unlock_shared(7, 8);
--@ session b
SELECT pg_advisory_unlock_shared(7, 8);
--@ await c
--@ session c
SELECT pg_advisory_unlock_all();

-- A transaction lock is let go at commit.
--@ session a
BEGIN;
SELECT pg_advisory_xact_lock(99);
--@ session b
--@ async
SELECT pg_advisory_xact_lock_shared(99);
--@ session c
SELECT pg_try_advisory_lock_shared(99);
--@ session a
COMMIT;
--@ await b
--@ session main
SELECT * FROM locks WHERE locktype = 'advisory';

-- ---------------------------------------------------------------------
-- Deadlocks.  The session that closes the cycle has the short
-- deadlock_timeout and is the one that gives up.
-- Two sessions upgrading the same table lock.
--@ session a
SET deadlock_timeout = '100s';
BEGIN;
LOCK TABLE u IN SHARE MODE;
--@ session b
SET deadlock_timeout = '10ms';
BEGIN;
LOCK TABLE u IN SHARE MODE;
--@ session a
--@ async
UPDATE u SET v = v + 10 WHERE id = 1;
--@ session b
--@ error 40P01
UPDATE u SET v = v + 20 WHERE id = 2;
ROLLBACK;
--@ await a
--@ session a
COMMIT;

-- Three sessions over rows.
--@ session c
SET deadlock_timeout = '100s';
--@ session a
BEGIN;
UPDATE r SET note = 'a1' WHERE id = 1;
--@ session b
SET deadlock_timeout = '100s';
BEGIN;
UPDATE r SET note = 'b2' WHERE id = 2;
--@ session c
BEGIN;
UPDATE r SET note = 'c3' WHERE id = 3;
SET deadlock_timeout = '10ms';
--@ session a
--@ async
UPDATE r SET note = 'a2' WHERE id = 2;
--@ session b
--@ async
UPDATE r SET note = 'b3' WHERE id = 3;
--@ session main
SELECT * FROM waits;
--@ session c
--@ error 40P01
UPDATE r SET note = 'c1' WHERE id = 1;
--@ error 25P02
SELECT 1;
ROLLBACK;
--@ await b
--@ session b
COMMIT;
--@ await a
--@ session a
COMMIT;
--@ session main
SELECT id, note FROM r WHERE id <= 3 ORDER BY id;

-- Two sessions over one row: both hold a share lock and both want to
-- update it.
--@ session a
BEGIN;
SELECT id, note FROM r WHERE id = 4 FOR SHARE;
--@ session b
SET deadlock_timeout = '10ms';
BEGIN;
SELECT id, note FROM r WHERE id = 4 FOR SHARE;
--@ session a
--@ async
UPDATE r SET note = 'a4' WHERE id = 4 RETURNING id, note;
--@ session b
--@ error 40P01
UPDATE r SET note = 'b4' WHERE id = 4;
ROLLBACK;
--@ await a
--@ session a
COMMIT;

-- Two sessions over advisory locks.  The victim's statement fails, but a
-- session lock it already had stays with it until it lets go.
--@ session a
SELECT pg_advisory_lock(1);
--@ session b
SELECT pg_advisory_lock(2);
--@ session a
--@ async
SELECT pg_advisory_lock(2);
--@ session b
--@ error 40P01
SELECT pg_advisory_lock(1);
--@ session main
SELECT * FROM locks WHERE locktype = 'advisory';
--@ session b
SELECT pg_advisory_unlock(2);
--@ await a
--@ session a
SELECT pg_advisory_unlock_all();
RESET deadlock_timeout;
--@ session b
RESET deadlock_timeout;
--@ session c
RESET deadlock_timeout;

-- ---------------------------------------------------------------------
-- Ending a wait from outside.  A cancel request ends the waiting
-- statement; inside a transaction block the transaction is then failed.
--@ session a
BEGIN;
LOCK TABLE u IN EXCLUSIVE MODE;
--@ session b
BEGIN;
SELECT count(*) FROM t;
--@ error 57014
--@ async
UPDATE u SET v = 0 WHERE id = 1;
--@ cancel b
--@ await b
--@ session b
--@ error 25P02
SELECT count(*) FROM t;
ROLLBACK;
-- in a savepoint, only the savepoint is
BEGIN;
SAVEPOINT s;
--@ error 57014
--@ async
SELECT id FROM u WHERE id = 1 FOR UPDATE;
--@ cancel b
--@ await b
--@ session b
ROLLBACK TO SAVEPOINT s;
SELECT count(*) FROM t;
COMMIT;
-- pg_cancel_backend does the same, found by application_name
--@ error 57014
--@ async
UPDATE u SET v = 1 WHERE id = 2;
--@ session main
SELECT * FROM waits;
SELECT pg_cancel_backend(pid) FROM pg_stat_activity WHERE application_name = 'b';
--@ await b
-- pg_terminate_backend ends the session
--@ session b
--@ error 57P01
--@ async
DELETE FROM u WHERE id = 3;
--@ session main
SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = 'b';
--@ await b
--@ session main
SELECT * FROM waits;
-- terminating the holder lets its waiters go
--@ session c
--@ async
UPDATE u SET v = v + 5 WHERE id = 3 RETURNING id, v;
--@ session main
SELECT pg_terminate_backend(pid, 10000) FROM pg_stat_activity WHERE application_name = 'a';
--@ await c
--@ session a
--@ error 57P01
SELECT 1;
--@ session main
SELECT * FROM waits;
SELECT id, v FROM u ORDER BY id;

-- Who may cancel whom.
CREATE ROLE alice LOGIN;
CREATE ROLE bob LOGIN;
GRANT SELECT, UPDATE ON u TO alice, bob;
--@ session a
BEGIN;
LOCK TABLE u IN EXCLUSIVE MODE;
--@ session bo user=bob
--@ error 57014
--@ async
UPDATE u SET v = v + 1 WHERE id = 1;
--@ session b
--@ async
UPDATE u SET v = v + 1 WHERE id = 2;
--@ session al user=alice
SELECT application_name, usename FROM pg_stat_activity
WHERE application_name IN ('b', 'bo') ORDER BY 1;
--@ error 42501
SELECT pg_cancel_backend(pid) FROM pg_stat_activity WHERE application_name = 'b';
--@ error 42501
SELECT pg_cancel_backend(pid) FROM pg_stat_activity WHERE application_name = 'bo';
--@ error 42501
SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = 'bo';
--@ session main
GRANT pg_signal_backend TO alice;
--@ session al
SELECT pg_cancel_backend(pid) FROM pg_stat_activity WHERE application_name = 'bo';
--@ await bo
--@ session al
-- a superuser's backend is still out of reach
--@ error 42501
SELECT pg_cancel_backend(pid) FROM pg_stat_activity WHERE application_name = 'b';
--@ session main
SELECT * FROM waits;
--@ session a
COMMIT;
--@ await b
--@ session main
SELECT id, v FROM u ORDER BY id;
SELECT id, v, note FROM t ORDER BY id;
SELECT id, note FROM r ORDER BY id;
