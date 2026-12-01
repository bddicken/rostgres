-- The runner's support for statements that wait for a lock (--@ async,
-- --@ await, --@ cancel) and for restarting on the other server's binaries
-- (--@ restart ... swap), each used once.

CREATE TABLE acct (id int PRIMARY KEY, balance int NOT NULL);
INSERT INTO acct VALUES (1, 100), (2, 200);

-- A row lock makes the second writer wait until the first commits.
--@ session a
BEGIN;
UPDATE acct SET balance = balance - 10 WHERE id = 1;
--@ session b
--@ async
UPDATE acct SET balance = balance + 1 WHERE id = 1 RETURNING *;
--@ session main
-- (What an idle session is recorded as waiting for is set a moment after it
-- answers, so only the busy one's wait event is shown.)
SELECT application_name, state,
       CASE WHEN state = 'active' THEN wait_event_type || ':' || wait_event END AS waits_for
FROM pg_stat_activity WHERE application_name IN ('a', 'b') ORDER BY 1;
--@ session a
COMMIT;
--@ await b
--@ session b
SELECT * FROM acct ORDER BY id;

-- A statement that does not have to wait is answered at once.
--@ async
SELECT 1;
--@ await

-- A cancel request ends a wait.
--@ session a
BEGIN;
LOCK TABLE acct IN ACCESS EXCLUSIVE MODE;
--@ session b
--@ error 57014
--@ async
SELECT count(*) FROM acct;
--@ cancel b
--@ await b
--@ session a
ROLLBACK;

-- A deadlock.  Whoever's deadlock_timeout runs out first looks for the
-- cycle and gives up its own statement, so the timeouts decide the victim.
--@ session a
SET deadlock_timeout = '100s';
BEGIN;
UPDATE acct SET balance = 0 WHERE id = 1;
--@ session b
SET deadlock_timeout = '10ms';
BEGIN;
UPDATE acct SET balance = 0 WHERE id = 2;
--@ session a
--@ async
UPDATE acct SET balance = 1 WHERE id = 2;
--@ session b
--@ error 40P01
UPDATE acct SET balance = 1 WHERE id = 1;
ROLLBACK;
--@ await a
--@ session a
COMMIT;
SELECT * FROM acct ORDER BY id;

-- The other server's binaries open this data directory: after a clean
-- shutdown, and after a crash, replaying WAL the first server wrote.
--@ restart fast swap
--@ session main
SELECT * FROM acct ORDER BY id;
INSERT INTO acct VALUES (3, 300);
--@ restart immediate swap
SELECT * FROM acct ORDER BY id;
