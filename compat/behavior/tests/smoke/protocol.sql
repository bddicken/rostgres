-- The runner's support for what drivers do with the extended protocol
-- (named statements and portals, fetching in pieces, pipelines) and for
-- logging in with a password, each directive used once.

--@ hba local all alice scram-sha-256

CREATE TABLE t (id int PRIMARY KEY, name text NOT NULL);
INSERT INTO t SELECT i, 'n' || i FROM generate_series(1, 7) i;

-- A statement parsed once under a name, executed with parameters.
--@ prepare by_id
SELECT id, name FROM t WHERE id <= $1 ORDER BY id;
--@ execute by_id 2

-- The same, three rows at a time: PortalSuspended, then the rest.
--@ rows 3
--@ execute by_id 7
--@ close by_id

-- A named portal stays open inside a transaction block and is executed
-- a piece at a time.
BEGIN;
--@ portal c
SELECT id FROM t ORDER BY id DESC;
--@ fetch c 2
--@ fetch c
COMMIT;

-- Statements sent back to back.  Up to the Sync they are one transaction,
-- which the error ends; after it the server goes on.
--@ pipeline
INSERT INTO t VALUES (8, 'eight');
--@ error 23505
INSERT INTO t VALUES (1, 'again');
--@ sync
SELECT count(*) FROM t;
--@ end pipeline

-- A password given in plain text is stored with a random salt, and the
-- state probe would see that.  This is the SCRAM verifier of 'secret' with
-- the salt 'behavior-suite-1' and 4096 iterations.
CREATE ROLE alice LOGIN PASSWORD 'SCRAM-SHA-256$4096:YmVoYXZpb3Itc3VpdGUtMQ==$2u0ndlDpwMH4KxEcFnwtHjbzIDCjliL86A+8rC6jswg=:7TkkCAN6aN6kU2dN8BGcKQkSNTALLEazHOBPJNE5quo=';
--@ session a user=alice password=secret
SELECT current_user;
