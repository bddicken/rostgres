-- A payments service that pipelines: it sends a batch of statements back
-- to back and reads the answers afterwards, as libpq's pipeline mode and
-- the asynchronous drivers do.  Everything before a Sync is one implicit
-- transaction; an error makes the server skip the rest of the batch up to
-- the next Sync, and rolls back what the batch did before it.  Each
-- pipeline is one step; the reads between them show what it left behind.
--
-- Sessions: main, and other (holds a lock once).

CREATE TABLE account (
    id int PRIMARY KEY,
    owner text NOT NULL,
    balance numeric(10,2) NOT NULL CHECK (balance >= 0)
);
CREATE TABLE transfer (
    id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    src int NOT NULL REFERENCES account,
    dst int NOT NULL REFERENCES account,
    amount numeric(10,2) NOT NULL CHECK (amount > 0)
);
INSERT INTO account VALUES (1, 'ann', 100), (2, 'bob', 50), (3, 'cy', 0);

-- A transfer: three writes and a read, one round trip.
--@ pipeline
--@ bind 1 2 10
INSERT INTO transfer (src, dst, amount) VALUES ($1, $2, $3) RETURNING id, amount;
--@ bind 1 10
UPDATE account SET balance = balance - $2 WHERE id = $1 RETURNING balance;
--@ bind 2 10
UPDATE account SET balance = balance + $2 WHERE id = $1 RETURNING balance;
SELECT id, balance FROM account ORDER BY id;
--@ end pipeline
SELECT id, src, dst, amount FROM transfer ORDER BY id;

-- Two more transfers, one batch each, read back after each.
--@ pipeline
--@ bind 2 3 15
INSERT INTO transfer (src, dst, amount) VALUES ($1, $2, $3) RETURNING id;
--@ bind 2 -15
UPDATE account SET balance = balance + $2 WHERE id = $1;
--@ bind 3 15
UPDATE account SET balance = balance + $2 WHERE id = $1;
--@ end pipeline
SELECT id, balance FROM account ORDER BY id;
--@ pipeline
--@ bind 3 1 5
INSERT INTO transfer (src, dst, amount) VALUES ($1, $2, $3) RETURNING id;
--@ bind 3 -5
UPDATE account SET balance = balance + $2 WHERE id = $1;
--@ bind 1 5
UPDATE account SET balance = balance + $2 WHERE id = $1;
--@ end pipeline
SELECT id, balance FROM account ORDER BY id;
-- The books balance: what each account sent and received.
SELECT a.id, a.balance,
       coalesce((SELECT sum(amount) FROM transfer WHERE dst = a.id), 0)
     - coalesce((SELECT sum(amount) FROM transfer WHERE src = a.id), 0) AS net
FROM account a ORDER BY a.id;
-- A transfer that is not positive fails at the first statement.
--@ pipeline
--@ bind 1 2 0
--@ error 23514
INSERT INTO transfer (src, dst, amount) VALUES ($1, $2, $3) RETURNING id;
--@ bind 1 0
UPDATE account SET balance = balance + $2 WHERE id = $1;
--@ end pipeline

-- One transaction: both statements see the same transaction ID, which the
-- next statement on its own does not.
--@ pipeline
SELECT pg_current_xact_id() AS xid;
INSERT INTO account VALUES (4, 'dee', 0);
SELECT pg_current_xact_id() AS xid;
--@ end pipeline
SELECT pg_current_xact_id() AS xid;
SELECT xmin, id FROM account WHERE id = 4;

-- An overdraft: the CHECK fails at the second statement.  The first one's
-- insert is rolled back with it, and the third is never run: it gets no
-- answer at all.
--@ pipeline
--@ bind 3 1 50
INSERT INTO transfer (src, dst, amount) VALUES ($1, $2, $3) RETURNING id;
--@ bind 3 50
--@ error 23514
UPDATE account SET balance = balance - $2 WHERE id = $1;
--@ bind 1 50
UPDATE account SET balance = balance + $2 WHERE id = $1;
--@ end pipeline
SELECT id, src, dst, amount FROM transfer ORDER BY id;
SELECT id, balance FROM account ORDER BY id;
-- The identity column's sequence is not transactional: the lost insert
-- used a number.
--@ bind 2 3 1
INSERT INTO transfer (src, dst, amount) VALUES ($1, $2, $3) RETURNING id;

-- Several Syncs in one pipeline: an error skips only up to the next one.
--@ pipeline
INSERT INTO account VALUES (5, 'eve', 20);
--@ error 23505
INSERT INTO account VALUES (1, 'ann again', 0);
SELECT 'skipped';
--@ sync
INSERT INTO account VALUES (6, 'fay', 30);
SELECT id, owner FROM account WHERE id >= 4 ORDER BY id;
--@ sync
SELECT count(*) FROM account;
--@ end pipeline
SELECT id, owner, balance FROM account ORDER BY id;

-- A failure before anything runs: Parse fails, and Bind and Execute of
-- that statement are skipped with everything after them.
--@ pipeline
INSERT INTO account VALUES (7, 'gus', 1);
--@ error 42601
INSERT INTO acount VALUES (8, 'hal', 1) RETRUNING id;
INSERT INTO account VALUES (9, 'ida', 1);
--@ end pipeline
--@ pipeline
INSERT INTO account VALUES (7, 'gus', 1);
--@ error 42P01
INSERT INTO acount VALUES (8, 'hal', 1);
--@ end pipeline
SELECT count(*) FROM account WHERE id >= 7;

-- An explicit transaction block across Syncs.  ReadyForQuery says where
-- the transaction stands after each one: T inside the block, E once it
-- failed, I outside.
--@ pipeline
BEGIN;
--@ bind 6 1 5
INSERT INTO transfer (src, dst, amount) VALUES ($1, $2, $3) RETURNING id;
--@ sync
UPDATE account SET balance = balance - 5 WHERE id = 6;
UPDATE account SET balance = balance + 5 WHERE id = 1;
COMMIT;
--@ end pipeline
SELECT id, balance FROM account WHERE id IN (1, 6) ORDER BY id;
--@ pipeline
BEGIN;
INSERT INTO account VALUES (10, 'jo', 10);
--@ error 22012
SELECT 1 / 0;
INSERT INTO account VALUES (11, 'kim', 10);
--@ sync
--@ error 25P02
SELECT 'aborted';
--@ sync
ROLLBACK;
--@ end pipeline
SELECT count(*) FROM account WHERE id >= 10;

-- Savepoints work inside a pipelined block, across a failing Sync.
--@ pipeline
BEGIN;
INSERT INTO account VALUES (10, 'jo', 10);
SAVEPOINT before_kim;
--@ error 23505
INSERT INTO account VALUES (10, 'jo twice', 10);
--@ sync
ROLLBACK TO SAVEPOINT before_kim;
INSERT INTO account VALUES (11, 'kim', 10);
COMMIT;
--@ end pipeline
SELECT id, owner FROM account WHERE id >= 10 ORDER BY id;

-- COMMIT without BEGIN inside the implicit transaction commits what came
-- before it (with a warning), and a later error only undoes what follows.
--@ pipeline
INSERT INTO account VALUES (12, 'lu', 1);
COMMIT;
INSERT INTO account VALUES (13, 'max', 1);
--@ error 23505
INSERT INTO account VALUES (13, 'max again', 1);
--@ end pipeline
SELECT id, owner FROM account WHERE id >= 12 ORDER BY id;

-- Commands that refuse to run inside a transaction block also refuse a
-- pipeline, except as its first statement.
--@ pipeline
VACUUM account;
SELECT count(*) FROM account;
--@ end pipeline
--@ pipeline
SELECT count(*) FROM account;
--@ error 25001
VACUUM account;
--@ end pipeline
--@ pipeline
--@ error 25P01
LOCK TABLE account IN SHARE MODE;
SELECT count(*) FROM account;
--@ end pipeline
--@ pipeline
BEGIN;
LOCK TABLE account IN SHARE MODE;
SELECT mode, granted FROM pg_locks WHERE relation = 'account'::regclass AND pid = pg_backend_pid();
COMMIT;
--@ end pipeline

-- Settings made in a pipeline that fails are undone; in one that
-- succeeds, they stay.
--@ pipeline
SET search_path = nowhere;
SET LOCAL work_mem = '1MB';
SHOW work_mem;
--@ error 22012
SELECT 1 / 0;
--@ end pipeline
SHOW search_path;
--@ pipeline
SET application_name = 'batch';
SET LOCAL work_mem = '2MB';
SHOW work_mem;
--@ end pipeline
SHOW work_mem;
SELECT current_setting('application_name');
RESET application_name;

-- A deferred constraint is checked when the implicit transaction commits,
-- at the Sync; the error counts against the last statement before it.
CREATE TABLE pairing (
    id int PRIMARY KEY,
    partner int NOT NULL REFERENCES pairing DEFERRABLE INITIALLY DEFERRED
);
--@ pipeline
INSERT INTO pairing VALUES (1, 2);
--@ error 23503
INSERT INTO pairing VALUES (3, 4);
--@ end pipeline
--@ pipeline
INSERT INTO pairing VALUES (1, 2);
INSERT INTO pairing VALUES (2, 1);
SELECT id, partner FROM pairing ORDER BY id;
--@ end pipeline
SELECT id, partner FROM pairing ORDER BY id;

-- Named statements in a pipeline: parsed, executed three times, closed,
-- all before the first answer is read.
--@ pipeline
--@ prepare move
INSERT INTO transfer (src, dst, amount) VALUES ($1, $2, $3) RETURNING id, src, dst;
--@ execute move 1 2 1
--@ execute move 2 1 2
--@ binary
--@ execute move 1 3 3
--@ close move
--@ end pipeline
SELECT count(*), sum(amount) FROM transfer;
-- A statement parsed in a pipeline that then fails stays prepared: it is
-- not part of the transaction.
--@ pipeline
--@ prepare survivor
SELECT count(*) FROM transfer;
--@ execute survivor
--@ error 22012
SELECT 1 / 0;
--@ end pipeline
--@ execute survivor
SELECT name, from_sql FROM pg_prepared_statements ORDER BY name;
--@ close survivor

-- A named portal fetched in pieces inside a pipelined block.
--@ pipeline
BEGIN;
--@ portal by_owner
SELECT id, owner FROM account ORDER BY owner;
--@ fetch by_owner 3
--@ fetch by_owner 3
--@ close portal by_owner
--@ error 34000
--@ fetch by_owner 1
--@ sync
ROLLBACK;
--@ end pipeline

-- Rows compared as a set, binary results, a notice, COPY out and an empty
-- statement, all in one pipeline.
--@ pipeline
--@ unordered
SELECT owner FROM account WHERE balance > 0;
--@ binary
SELECT id, balance FROM account WHERE id <= 2 ORDER BY id;
DO $$ BEGIN RAISE NOTICE 'accounts: %', (SELECT count(*) FROM account); END $$;
COPY (SELECT id, owner FROM account WHERE id <= 3 ORDER BY id) TO STDOUT;
;
SELECT 'last';
--@ end pipeline

-- A pipeline that has to wait for a lock: sent with --@ async, it runs
-- up to the locked row and waits there, and the rest follows once the
-- other session commits.
--@ session other
BEGIN;
UPDATE account SET balance = balance + 100 WHERE id = 1;
--@ session main
--@ async
--@ pipeline
UPDATE account SET balance = balance + 1 WHERE id = 2 RETURNING balance;
UPDATE account SET balance = balance + 1 WHERE id = 1 RETURNING balance;
SELECT id, balance FROM account WHERE id <= 2 ORDER BY id;
--@ end pipeline
--@ session other
SELECT id, balance FROM account WHERE id <= 2 ORDER BY id;
COMMIT;
--@ await main
--@ session main
SELECT id, balance FROM account WHERE id <= 2 ORDER BY id;

-- Schema and data in one batch: each statement is parsed only after the
-- one before it has run, so the insert can use the table just made.
--@ pipeline
CREATE TABLE audit (at int GENERATED ALWAYS AS IDENTITY, note text NOT NULL);
INSERT INTO audit (note) VALUES ('created in a pipeline');
SELECT at, note FROM audit;
--@ end pipeline
SELECT to_regclass('audit') IS NOT NULL AS audit_exists;
-- When the batch fails, the table goes with it.
--@ pipeline
CREATE TABLE audit2 (note text);
INSERT INTO audit2 VALUES ('lost');
--@ error 22012
SELECT 1 / 0;
--@ end pipeline
SELECT to_regclass('audit2') IS NULL AS audit2_gone;
-- One Sync after each statement: each commits on its own, and the failed
-- one still used up an identity value.
--@ pipeline
INSERT INTO audit (note) VALUES ('one');
--@ sync
--@ error 23502
INSERT INTO audit (note) VALUES (NULL);
--@ sync
INSERT INTO audit (note) VALUES ('three');
--@ end pipeline
SELECT at, note FROM audit ORDER BY at;
-- TRUNCATE in a failing batch is undone too.
--@ pipeline
TRUNCATE audit;
SELECT count(*) FROM audit;
--@ error 22012
SELECT 1 / 0;
--@ end pipeline
SELECT count(*) FROM audit;

-- Sequences are not rolled back.
CREATE SEQUENCE ticket;
--@ pipeline
SELECT nextval('ticket');
SELECT nextval('ticket');
--@ error 22012
SELECT 1 / 0;
--@ end pipeline
SELECT nextval('ticket');

-- Notifications go out when the batch commits, at its Sync, and not at
-- all from one that fails.
--@ session other
LISTEN batch_done;
--@ session main
--@ pipeline
NOTIFY batch_done, 'first';
--@ sync
NOTIFY batch_done, 'rolled back';
--@ error 22012
SELECT 1 / 0;
--@ sync
NOTIFY batch_done, 'second';
--@ end pipeline
--@ session other
SELECT 'listening';
UNLISTEN batch_done;
--@ session main

-- Month-end interest, one prepared statement executed in a batch of four
-- separate transactions; an unknown account changes nothing.
--@ prepare add_interest
UPDATE account SET balance = balance + round(balance * 0.01, 2) WHERE id = $1 RETURNING id, balance;
--@ pipeline
--@ execute add_interest 1
--@ sync
--@ execute add_interest 2
--@ sync
--@ execute add_interest 99
--@ sync
--@ execute add_interest 6
--@ end pipeline
SELECT id, balance FROM account ORDER BY id;
--@ close add_interest

-- A clerk who may read but not write: the batch stops at the insert.
CREATE ROLE clerk LOGIN;
GRANT SELECT ON account TO clerk;
--@ session clerk user=clerk
--@ pipeline
SELECT count(*) FROM account;
--@ error 42501
INSERT INTO account VALUES (20, 'clerk', 0);
SELECT 'not reached';
--@ end pipeline
--@ disconnect clerk
--@ session main
SELECT count(*) FROM account WHERE id = 20;

-- An index made and used in one batch, with a setting local to it.
--@ pipeline
CREATE INDEX account_owner ON account (owner);
SET LOCAL enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM account WHERE owner = 'kim';
SELECT id FROM account WHERE owner = 'kim';
--@ end pipeline
SHOW enable_seqscan;

-- Two-phase commit from a pipeline: the block is prepared in one batch and
-- committed in another, where COMMIT PREPARED has to come first.
--@ config max_prepared_transactions = 2
--@ pipeline
BEGIN;
INSERT INTO account VALUES (30, 'two-phase', 7);
PREPARE TRANSACTION 'settle';
--@ end pipeline
SELECT gid, owner = current_user AS mine FROM pg_prepared_xacts;
SELECT count(*) FROM account WHERE id = 30;
--@ pipeline
SELECT 'first';
--@ error 25001
COMMIT PREPARED 'settle';
--@ end pipeline
--@ pipeline
COMMIT PREPARED 'settle';
SELECT count(*) FROM account WHERE id = 30;
--@ end pipeline
SELECT count(*) FROM pg_prepared_xacts;

-- Statements prepared by SQL are executed by name in a pipeline as well.
-- DEALLOCATE is not undone when the batch fails.
PREPARE owner_of (int) AS SELECT owner FROM account WHERE id = $1;
--@ pipeline
--@ execute owner_of 1
--@ execute owner_of 2
DEALLOCATE ALL;
--@ error 26000
--@ execute owner_of 3
--@ end pipeline
SELECT count(*) FROM pg_prepared_statements;

-- The end-of-day report, read in one batch.
--@ pipeline
SELECT count(*) AS accounts, sum(balance) AS total FROM account;
SELECT count(*) AS transfers, sum(amount) AS moved FROM transfer;
--@ unordered
SELECT owner FROM account WHERE balance < 10;
SELECT max(id) AS last_transfer FROM transfer;
--@ end pipeline

-- An empty pipeline is a lone Sync.
--@ pipeline
--@ end pipeline

SELECT id, src, dst, amount FROM transfer ORDER BY id;
SELECT id, owner, balance FROM account ORDER BY id;
