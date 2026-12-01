-- Large objects, through the functions a client can call with SELECT.
--
-- Objects are made every way there is (chosen and server-assigned OIDs,
-- from bytea, from a file), then read and written through descriptors:
-- seeks from every origin, reads across the 2 kB pages of pg_largeobject,
-- truncation that shrinks and that extends with a hole, sparse objects far
-- beyond their data.  Descriptors live as long as their transaction (or
-- subtransaction), and a read-only descriptor reads from the snapshot it was
-- opened with while another session changes the object.  An object of a few
-- MB is checked by hash, page by page.  Then ownership and privileges, the
-- predefined roles, default privileges, comments, the lo extension's
-- trigger, a clean restart and a crash.  What is left at the end is small
-- and is dumped with its data, owner, ACL and comment.
--
-- Modes: INV_WRITE = x'20000' = 131072, INV_READ = x'40000' = 262144,
-- both = 393216.  Whence: 0 = SEEK_SET, 1 = SEEK_CUR, 2 = SEEK_END.

-- Server-assigned OIDs are kept in a table so later statements can find them.
CREATE TABLE lo_refs (name text PRIMARY KEY, loid oid NOT NULL);

------------------------------------------------------------------------------
-- Creating.
------------------------------------------------------------------------------

SELECT lo_create(1001);
--@ error 23505
SELECT lo_create(1001);
INSERT INTO lo_refs VALUES ('assigned', lo_create(0)) RETURNING name, loid;
INSERT INTO lo_refs VALUES ('creat', lo_creat(-1)) RETURNING name, loid;
SELECT lo_from_bytea(1002,
    (SELECT decode(string_agg(lpad(to_hex(i % 256), 2, '0'), '' ORDER BY i), 'hex')
     FROM generate_series(0, 5999) AS i));
INSERT INTO lo_refs VALUES ('from_bytea', lo_from_bytea(0, '\x68656c6c6f')) RETURNING name, loid;
--@ error 23505
SELECT lo_from_bytea(1002, '\x00');

SELECT m.oid, m.lomowner::regrole, m.lomacl, r.name
FROM pg_largeobject_metadata m LEFT JOIN lo_refs r ON r.loid = m.oid
ORDER BY m.oid;

-- An empty object has no pages; 6000 bytes take three.
SELECT loid, pageno, octet_length(data), substring(data FROM 1 FOR 4), substring(data FROM octet_length(data) - 3)
FROM pg_largeobject ORDER BY loid, pageno;

------------------------------------------------------------------------------
-- lo_get and lo_put: whole, in slices, across pages, past the end.
------------------------------------------------------------------------------

SELECT lo_get(1001), length(lo_get(1002)), md5(lo_get(1002));
SELECT lo_get(1002, 0, 8), lo_get(1002, 2040, 16), lo_get(1002, 4090, 12);
SELECT lo_get(1002, 5990, 100), lo_get(1002, 6000, 5), lo_get(1002, 7000, 10), lo_get(1002, 100, 0);
SELECT lo_get(loid) FROM lo_refs ORDER BY name;

-- A put that spans a page boundary rewrites both pages.
SELECT lo_put(1002, 2045, '\xaabbccddeeff');
SELECT lo_get(1002, 2040, 16);
SELECT pageno, octet_length(data), substring(data FROM 2044 FOR 5) FROM pg_largeobject WHERE loid = 1002 ORDER BY pageno;

-- A put past the end leaves a hole of zeros.
SELECT lo_put(1001, 0, '\x0102');
SELECT lo_put(1001, 10, '\x0a0b');
SELECT lo_get(1001), length(lo_get(1001));

------------------------------------------------------------------------------
-- Descriptors.
------------------------------------------------------------------------------

BEGIN;
SELECT lo_open(1001, 393216) AS fd;
SELECT lowrite(0, 'header:');
SELECT lo_tell(0), lo_tell64(0);
SELECT lo_lseek(0, 0, 0), loread(0, 4);
SELECT lo_lseek(0, 2, 1), loread(0, 3);
SELECT lo_lseek(0, -2, 2), loread(0, 100);
SELECT lo_lseek64(0, -5, 2), lo_tell(0);
SELECT lowrite(0, 'tail-written'), lo_tell(0);
SELECT lo_lseek(0, 0, 0), loread(0, 1000);
-- A negative length reads nothing; an empty write writes nothing.
SELECT loread(0, -5), lowrite(0, ''), lo_tell(0);
SELECT lo_open(1002, 262144) AS fd2;
SELECT lo_lseek(1, 2046, 0), loread(1, 6);
SELECT lo_close(1);
SAVEPOINT closed;
--@ error 42704
SELECT loread(1, 1);
ROLLBACK TO closed;
COMMIT;
SELECT lo_get(1001);

-- Descriptors do not outlive their transaction.
--@ error 42704
SELECT loread(0, 1);
SELECT lo_open(1001, 262144);
--@ error 42704
SELECT lo_tell(0);
-- Within one statement a descriptor is usable.
SELECT loread(lo_open(1001, 262144), 6);

-- Truncation: shrink into the middle of a page, then extend with a hole.
BEGIN;
SELECT lo_open(1002, 131072);
SELECT lo_truncate(0, 3000);
SELECT pageno, octet_length(data) FROM pg_largeobject WHERE loid = 1002 ORDER BY pageno;
SELECT lo_truncate64(0, 9000);
SELECT pageno, octet_length(data) FROM pg_largeobject WHERE loid = 1002 ORDER BY pageno;
SELECT lo_lseek(0, 0, 2), lo_tell(0);
SELECT lo_truncate(0, 2048);
SELECT pageno, octet_length(data) FROM pg_largeobject WHERE loid = 1002 ORDER BY pageno;
SELECT lo_truncate(0, 4100);
COMMIT;
SELECT length(lo_get(1002)), lo_get(1002, 2040, 16), lo_get(1002, 4090, 20);
SELECT pageno, octet_length(data), md5(data) FROM pg_largeobject WHERE loid = 1002 ORDER BY pageno;

-- Savepoints: a descriptor opened in a rolled-back subtransaction is gone,
-- one opened in a released one belongs to the parent, and writes undone by a
-- rollback stay undone although the position moved.
BEGIN;
SELECT lo_open(1001, 393216);
SAVEPOINT a;
SELECT lo_open(1002, 262144);
ROLLBACK TO a;
SELECT loread(0, 6);
SAVEPOINT b;
--@ error 42704
SELECT loread(1, 6);
ROLLBACK TO b;
SAVEPOINT c;
SELECT lo_open(1002, 262144);
RELEASE c;
SELECT loread(1, 4);
SAVEPOINT d;
SELECT lo_lseek(0, 0, 0), lowrite(0, 'XXXXXX'), lo_tell(0);
ROLLBACK TO d;
SELECT lo_tell(0), lo_lseek(0, 0, 0), loread(0, 8);
COMMIT;

-- Modes and read-only descriptors.
BEGIN;
SELECT lo_open(1001, 262144);
--@ error 55000
SELECT lowrite(0, 'no');
ROLLBACK;
BEGIN;
SELECT lo_open(1001, 131072);
-- Opening for writing implies reading.
SELECT loread(0, 2);
ROLLBACK;
--@ error 22023
SELECT lo_open(1001, 0);
--@ error 22023
SELECT lo_open(1001, 1);
--@ error 42704
SELECT lo_open(424242, 262144);
BEGIN READ ONLY;
SELECT loread(lo_open(1001, 262144), 3);
--@ error 25006
SELECT lo_open(1001, 131072);
ROLLBACK;
BEGIN READ ONLY;
--@ error 25006
SELECT lo_put(1001, 0, '\x00');
ROLLBACK;

------------------------------------------------------------------------------
-- A read-only descriptor reads from its snapshot.
------------------------------------------------------------------------------

BEGIN;
SELECT lo_open(1002, 262144);
SELECT loread(0, 8);
--@ session other
SELECT lo_put(1002, 0, '\xffffffff');
--@ session main
SELECT lo_lseek(0, 0, 0), loread(0, 8);
SELECT lo_get(1002, 0, 8);
SELECT lo_open(1002, 393216);
SELECT loread(1, 8);
COMMIT;

-- Two writers of the same page: the second waits, and fails if the first
-- commits.  If the first rolls back, the second goes through.
BEGIN;
SELECT lo_put(1002, 0, '\x11');
--@ session other
--@ async
SELECT lo_put(1002, 1, '\x22');
--@ session main
ROLLBACK;
--@ await other
--@ session main
BEGIN;
SELECT lo_put(1002, 2, '\x33');
--@ session other
--@ async
--@ error XX000
SELECT lo_put(1002, 3, '\x44');
--@ session main
COMMIT;
--@ await other
--@ session main
SELECT lo_get(1002, 0, 8);
--@ disconnect other

------------------------------------------------------------------------------
-- Sparse objects.
------------------------------------------------------------------------------

SELECT lo_create(1003);
SELECT lo_put(1003, 1000000, 'tail');
SELECT pageno, octet_length(data), ltrim(data, '\x00'::bytea) FROM pg_largeobject WHERE loid = 1003 ORDER BY pageno;
SELECT length(lo_get(1003)), lo_get(1003, 999995, 20), lo_get(1003, 12345, 4);
SELECT md5(lo_get(1003)) = md5(decode(repeat('00', 1000000), 'hex') || 'tail'::bytea);

-- Beyond 2 GB the 32-bit functions give up.
SELECT lo_create(1004);
SELECT lo_put(1004, 3000000000, 'x');
SELECT pageno, octet_length(data) FROM pg_largeobject WHERE loid = 1004;
SELECT lo_get(1004, 2999999998, 10);
--@ error 54000
SELECT lo_get(1004);
-- Each of these opens a descriptor and uses it in the same statement.
SELECT lo_lseek64(lo_open(1004, 393216), 0, 2);
--@ error 22003
SELECT lo_lseek(lo_open(1004, 393216), 0, 2);
--@ error 22023
SELECT lo_lseek64(lo_open(1004, 393216), -1, 0);
--@ error 22023
SELECT lo_lseek(lo_open(1004, 393216), 0, 7);
--@ error 22023
SELECT lo_truncate64(lo_open(1004, 393216), 5000000000000);
BEGIN;
SELECT lo_open(1004, 393216);
SELECT lo_lseek64(0, 0, 2), lo_tell64(0);
SAVEPOINT s;
--@ error 22003
SELECT lo_tell(0);
ROLLBACK TO s;
SELECT lo_lseek(0, 2147483647, 0);
SAVEPOINT s;
--@ error 22003
SELECT lo_lseek(0, 1, 1);
ROLLBACK TO s;
SELECT lo_truncate64(0, 2049);
SELECT lo_lseek64(0, 0, 2), lo_tell(0), loread(0, 10);
COMMIT;
SELECT length(lo_get(1004)), ltrim(lo_get(1004), '\x00'::bytea), (SELECT count(*) FROM pg_largeobject WHERE loid = 1004);
--@ error 22023
SELECT lo_get(1004, 0, -1);
--@ error XX000
SELECT loread(lo_open(1004, 262144), 1100000000);
--@ error 42704
SELECT lo_close(77);
SELECT lo_unlink(1004);

------------------------------------------------------------------------------
-- A few MB, from a computed pattern.
------------------------------------------------------------------------------

SELECT lo_from_bytea(5000,
    (SELECT string_agg(sha256(int4send(i)), ''::bytea ORDER BY i) FROM generate_series(1, 100000) AS i));
SELECT length(lo_get(5000)), md5(lo_get(5000));
SELECT count(*), sum(octet_length(data)), min(pageno), max(pageno),
       md5(string_agg(data, ''::bytea ORDER BY pageno))
FROM pg_largeobject WHERE loid = 5000;
SELECT pageno, octet_length(data), md5(data)
FROM pg_largeobject WHERE loid = 5000 AND pageno IN (0, 1, 777, 1561, 1562) ORDER BY pageno;
SELECT lo_get(5000, 32 * 49999, 64) = sha256(int4send(50000)) || sha256(int4send(50001));
-- Overwrite a stretch in the middle through a descriptor, a page at a time.
BEGIN;
SELECT lo_open(5000, 393216);
SELECT lo_lseek(0, 1000000, 0);
SELECT sum(lowrite(0, decode(repeat(lpad(to_hex(k), 2, '0'), 2048), 'hex'))) FROM generate_series(1, 10) AS k;
SELECT lo_tell(0);
SELECT lo_lseek(0, 1000000 + 2048 * 3 - 2, 0), loread(0, 4);
COMMIT;
SELECT md5(lo_get(5000)), length(lo_get(5000));
SELECT pageno, octet_length(data), md5(data)
FROM pg_largeobject WHERE loid = 5000 AND pageno BETWEEN 487 AND 499 ORDER BY pageno;

------------------------------------------------------------------------------
-- Files on the server.
------------------------------------------------------------------------------

SELECT lo_export(1002, '@RUN@/lo1002.bin');
SELECT length(pg_read_binary_file('@RUN@/lo1002.bin')), md5(pg_read_binary_file('@RUN@/lo1002.bin')), md5(lo_get(1002));
SELECT lo_import('@RUN@/lo1002.bin', 1005);
INSERT INTO lo_refs VALUES ('imported', lo_import('@RUN@/lo1002.bin')) RETURNING name, loid;
SELECT md5(lo_get(1005)), md5(lo_get((SELECT loid FROM lo_refs WHERE name = 'imported')));
SELECT lo_export(5000, '@RUN@/lo5000.bin');
SELECT md5(pg_read_binary_file('@RUN@/lo5000.bin')) = md5(lo_get(5000));
--@ error 58P01
SELECT lo_import('@RUN@/no_such_file.bin');
--@ error 42704
SELECT lo_export(424242, '@RUN@/never.bin');
--@ error 58P01
SELECT lo_export(1002, '@RUN@/no_such_dir/x.bin');
--@ error 23505
SELECT lo_import('@RUN@/lo1002.bin', 1005);

------------------------------------------------------------------------------
-- Unlinking.
------------------------------------------------------------------------------

BEGIN;
SELECT lo_open(1005, 262144);
SELECT lo_unlink(1005);
SELECT count(*) FROM pg_largeobject WHERE loid = 1005;
SELECT count(*) FROM pg_largeobject_metadata WHERE oid = 1005;
--@ error 42704
SELECT loread(0, 1);
ROLLBACK;
SELECT md5(lo_get(1005)), (SELECT count(*) FROM pg_largeobject WHERE loid = 1005);
SELECT lo_unlink(1005), lo_unlink(5000);
--@ error 42704
SELECT lo_unlink(1005);
--@ error 42704
SELECT lo_get(5000);
SELECT loid, count(*), sum(octet_length(data)) FROM pg_largeobject GROUP BY loid ORDER BY loid;
SELECT oid, lomowner::regrole FROM pg_largeobject_metadata ORDER BY oid;

------------------------------------------------------------------------------
-- Owners and privileges.
------------------------------------------------------------------------------

CREATE ROLE lo_owner LOGIN;
CREATE ROLE lo_reader LOGIN;
CREATE ROLE lo_writer LOGIN;
CREATE ROLE lo_nobody LOGIN;
CREATE ROLE lo_auditor LOGIN IN ROLE pg_read_all_data;
CREATE ROLE lo_loader LOGIN IN ROLE pg_write_all_data;

SELECT lo_from_bytea(3001, 'owned by lo_owner');
ALTER LARGE OBJECT 3001 OWNER TO lo_owner;
COMMENT ON LARGE OBJECT 3001 IS 'the shared one';
SELECT oid, lomowner::regrole, lomacl, obj_description(oid, 'pg_largeobject')
FROM pg_largeobject_metadata WHERE oid = 3001;
--@ error 42704
ALTER LARGE OBJECT 424242 OWNER TO lo_owner;
--@ error 42704
COMMENT ON LARGE OBJECT 424242 IS 'nothing';

--@ session own user=lo_owner
GRANT SELECT ON LARGE OBJECT 3001 TO lo_reader;
GRANT SELECT, UPDATE ON LARGE OBJECT 3001 TO lo_writer;
--@ error 42704
GRANT SELECT ON LARGE OBJECT 424242 TO lo_reader;
--@ error 42501
GRANT SELECT ON LARGE OBJECT 1002 TO lo_reader;
--@ error 0LP01
GRANT INSERT ON LARGE OBJECT 3001 TO lo_reader;
SELECT lomacl FROM pg_largeobject_metadata WHERE oid = 3001;

--@ session main
SELECT r.rolname, p.priv, has_largeobject_privilege(r.rolname, 3001, p.priv)
FROM (VALUES ('lo_owner'), ('lo_reader'), ('lo_writer'), ('lo_nobody'), ('lo_auditor'), ('lo_loader')) AS r(rolname),
     (VALUES ('SELECT'), ('UPDATE')) AS p(priv)
ORDER BY r.rolname, p.priv;
SELECT has_largeobject_privilege(3001, 'SELECT, UPDATE WITH GRANT OPTION'),
       has_largeobject_privilege('lo_reader'::regrole, 3001::oid, 'SELECT'),
       has_largeobject_privilege('lo_reader', 424242, 'SELECT');
--@ error 22023
SELECT has_largeobject_privilege('lo_reader', 3001, 'DELETE');

--@ session rd user=lo_reader
SELECT lo_get(3001);
SELECT loread(lo_open(3001, 262144), 5);
--@ error 42501
SELECT lo_put(3001, 0, 'X');
--@ error 42501
SELECT lo_open(3001, 131072);
--@ error 42501
SELECT lo_unlink(3001);
--@ error 42501
ALTER LARGE OBJECT 3001 OWNER TO lo_reader;
--@ error 42501
SELECT loid FROM pg_largeobject;
-- Anyone may make one, and owns it.
SELECT lo_from_bytea(3010, 'reader''s own');
SELECT oid, lomowner::regrole FROM pg_largeobject_metadata WHERE oid >= 3000 ORDER BY oid;

--@ session nb user=lo_nobody
--@ error 42501
SELECT lo_get(3001);
--@ error 42501
SELECT lo_open(3001, 262144);

--@ session wr user=lo_writer
SELECT lo_put(3001, 0, 'OWNED');
SELECT lo_get(3001);

--@ session au user=lo_auditor
SELECT lo_get(3001), lo_get(1002, 0, 4), lo_get(3010);
--@ error 42501
SELECT lo_put(3001, 0, 'A');

--@ session ld user=lo_loader
-- A descriptor for writing reads too, so writing needs both privileges.
--@ error 42501
SELECT lo_put(3010, 0, 'R');
--@ error 42501
SELECT lo_get(3010);
--@ session main
GRANT pg_read_all_data TO lo_loader;
--@ session ld
SELECT lo_put(3010, 0, 'R');
SELECT lo_get(3010);

--@ session own
REVOKE SELECT ON LARGE OBJECT 3001 FROM lo_reader;
REVOKE UPDATE ON LARGE OBJECT 3001 FROM lo_writer;
GRANT SELECT ON LARGE OBJECT 3001 TO PUBLIC;
SELECT lomacl FROM pg_largeobject_metadata WHERE oid = 3001;
--@ session nb
SELECT lo_get(3001);
--@ session wr
--@ error 42501
SELECT lo_put(3001, 5, '!');
--@ session own
REVOKE SELECT ON LARGE OBJECT 3001 FROM PUBLIC;

-- lo_compat_privileges turns every check off.
--@ session main
SET lo_compat_privileges = on;
SET ROLE lo_nobody;
SELECT lo_get(3001);
-- lo_get reads with the statement's snapshot, from before the lo_put.
SELECT lo_put(3001, 5, '?'), lo_get(3001);
SELECT lo_get(3001);
RESET ROLE;
RESET lo_compat_privileges;
--@ session nb
--@ error 42501
SET lo_compat_privileges = on;
--@ error 42501
SELECT lo_get(3001);

-- Default privileges for the large objects a role makes.
--@ session own
ALTER DEFAULT PRIVILEGES GRANT SELECT ON LARGE OBJECTS TO lo_reader;
--@ error 0LP01
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT ON LARGE OBJECTS TO lo_reader;
--@ session main
ALTER DEFAULT PRIVILEGES FOR ROLE lo_owner GRANT SELECT, UPDATE ON LARGE OBJECTS TO lo_writer;
SELECT defaclrole::regrole, defaclnamespace, defaclobjtype, defaclacl FROM pg_default_acl ORDER BY defaclrole, defaclobjtype;
--@ session own
SELECT lo_from_bytea(3002, 'born with grants');
SELECT oid, lomowner::regrole, lomacl FROM pg_largeobject_metadata WHERE oid >= 3000 ORDER BY oid;
--@ session rd
SELECT lo_get(3002);
--@ session wr
SELECT lo_put(3002, 0, 'BORN');
SELECT lo_get(3002);
--@ session own
ALTER DEFAULT PRIVILEGES REVOKE SELECT ON LARGE OBJECTS FROM lo_reader;
SELECT lo_create(3003);
SELECT oid, lomacl FROM pg_largeobject_metadata WHERE oid >= 3002 ORDER BY oid;
-- The owner can unlink its own.
SELECT lo_unlink(3003);

--@ session main
--@ error 2BP01
DROP ROLE lo_owner;
SELECT classid::regclass, objid, deptype, refobjid::regrole
FROM pg_shdepend WHERE classid = 'pg_largeobject'::regclass ORDER BY objid, refobjid;
--@ disconnect rd
--@ disconnect nb
--@ disconnect wr
--@ disconnect au
--@ disconnect ld
--@ disconnect own

------------------------------------------------------------------------------
-- The lo extension: a table's references and the objects in step.
------------------------------------------------------------------------------

CREATE EXTENSION lo;
CREATE TABLE image (title text PRIMARY KEY, raster lo);
CREATE TRIGGER t_raster BEFORE UPDATE OR DELETE ON image
    FOR EACH ROW EXECUTE FUNCTION lo_manage(raster);
INSERT INTO image VALUES
    ('a', lo_from_bytea(2001, 'aaa')),
    ('b', lo_from_bytea(2002, 'bbb')),
    ('c', lo_from_bytea(2003, 'ccc')),
    ('d', lo_from_bytea(2005, 'ddd'));
SELECT title, raster, lo_oid(raster), lo_get(raster) FROM image ORDER BY title;
UPDATE image SET raster = lo_from_bytea(2004, 'AAA') WHERE title = 'a';
SELECT oid FROM pg_largeobject_metadata WHERE oid BETWEEN 2000 AND 2999 ORDER BY oid;
DELETE FROM image WHERE title = 'b';
UPDATE image SET title = 'cc' WHERE title = 'c';
UPDATE image SET raster = NULL WHERE title = 'd';
SELECT oid FROM pg_largeobject_metadata WHERE oid BETWEEN 2000 AND 2999 ORDER BY oid;
SELECT title, raster, lo_get(raster) FROM image ORDER BY title;
-- A rolled-back delete unlinks nothing.
BEGIN;
DELETE FROM image;
SELECT oid FROM pg_largeobject_metadata WHERE oid BETWEEN 2000 AND 2999 ORDER BY oid;
ROLLBACK;
SELECT oid FROM pg_largeobject_metadata WHERE oid BETWEEN 2000 AND 2999 ORDER BY oid;
-- Unlinking an object behind the table's back makes the trigger fail later.
INSERT INTO image VALUES ('e', lo_from_bytea(2006, 'eee'));
SELECT lo_unlink(2006);
--@ error 42704
DELETE FROM image WHERE title = 'e';
--@ error 42704
UPDATE image SET raster = lo_create(2007) WHERE title = 'e';
ALTER TABLE image DISABLE TRIGGER t_raster;
DELETE FROM image WHERE title = 'e';
ALTER TABLE image ENABLE TRIGGER t_raster;
-- The trigger does not run for TRUNCATE: the objects are orphaned, and found
-- the way vacuumlo finds them.
TRUNCATE image;
SELECT m.oid, lo_get(m.oid) FROM pg_largeobject_metadata m
WHERE m.oid BETWEEN 2000 AND 2999 AND NOT EXISTS (SELECT FROM image i WHERE i.raster = m.oid)
ORDER BY m.oid;
SELECT sum(lo_unlink(m.oid)) FROM pg_largeobject_metadata m
WHERE m.oid BETWEEN 2000 AND 2999 AND NOT EXISTS (SELECT FROM image i WHERE i.raster = m.oid);
INSERT INTO image VALUES ('f', lo_from_bytea(2008, 'fff')), ('g', lo_from_bytea(2009, 'ggg'));
SELECT title, raster, lo_get(raster) FROM image ORDER BY title;

-- Only small objects are left for the dump.
SELECT lo_unlink(1003), lo_unlink((SELECT loid FROM lo_refs WHERE name = 'imported'));
DELETE FROM lo_refs WHERE name = 'imported';

------------------------------------------------------------------------------
-- A clean restart, then a crash.
------------------------------------------------------------------------------

--@ snapshot
--@ restart fast
SELECT oid, lomowner::regrole, lomacl FROM pg_largeobject_metadata ORDER BY oid;
SELECT lo_get(1001), md5(lo_get(1002)), lo_get(3001), lo_get(3002);
--@ error 42704
SELECT loread(0, 1);
BEGIN;
SELECT lo_open(1002, 393216);
SELECT lo_lseek(0, 4000, 0), lowrite(0, 'before crash');
COMMIT;
SELECT lo_put(1001, 0, '\x4242');
--@ restart immediate
SELECT lo_get(1001), lo_get(1002, 3995, 20), length(lo_get(1002));
SELECT loid, pageno, octet_length(data), md5(data) FROM pg_largeobject ORDER BY loid, pageno;
INSERT INTO lo_refs VALUES ('after_crash', lo_create(0)) RETURNING name, loid;
SELECT lo_put((SELECT loid FROM lo_refs WHERE name = 'after_crash'), 0, 'made after recovery');
SELECT r.name, r.loid, lo_get(r.loid) FROM lo_refs r ORDER BY r.name;
