-- psql's large-object commands: \lo_import (a file into a new large object,
-- through the fast-path calls lo_creat/lo_open/lowrite), \lo_export, \lo_list,
-- \lo_unlink, with LASTOID, inside and outside a transaction
-- block, and their errors.  The server checks what arrived.

CREATE TABLE doc (id int PRIMARY KEY, title text, blob oid);
-- the files to import: a short text, and 300 kB of bytes that are not text
COPY (SELECT 'hello, large object' || chr(10) || 'second line') TO '@RUN@/hello.txt';
COPY (SELECT string_agg(md5(g::text), '' ORDER BY g) FROM generate_series(1, 9375) g)
    TO '@RUN@/big.hex';
CREATE ROLE reader LOGIN;

--@ psql
\echo '-- import, with and without a comment'
\lo_import '@RUN@/hello.txt'
\set hello :LASTOID
\lo_import '@RUN@/big.hex' 'three hundred kilobytes of hex'
\set big :LASTOID
INSERT INTO doc VALUES (1, 'hello', :hello), (2, 'big', :big);
\lo_list
\lo_list+
\echo '-- export, then the server compares'
\lo_export :hello '@RUN@/hello.out'
\lo_export :big '@RUN@/big.out'
--@ end psql

SELECT d.id, d.title, length(lo_get(d.blob)) AS bytes, md5(lo_get(d.blob)) AS md5,
       obj_description(d.blob, 'pg_largeobject') AS comment
FROM doc d ORDER BY d.id;
SELECT pg_read_binary_file('@RUN@/hello.out') = lo_get(blob) AS hello_same FROM doc WHERE id = 1;
SELECT pg_read_binary_file('@RUN@/big.out') = lo_get(blob) AS big_same,
       pg_read_binary_file('@RUN@/big.hex') = lo_get(blob) AS same_as_source
FROM doc WHERE id = 2;
SELECT loid, pageno, length(data) FROM pg_largeobject
WHERE loid = (SELECT blob FROM doc WHERE id = 2) AND pageno IN (0, 1, 146) ORDER BY pageno;

--@ psql
\set ON_ERROR_STOP off
\echo '-- inside a transaction block that rolls back'
BEGIN;
\lo_import '@RUN@/hello.txt' 'never kept'
SELECT count(*) AS in_block FROM pg_largeobject_metadata;
ROLLBACK;
SELECT count(*) AS after_rollback FROM pg_largeobject_metadata;
\echo '-- errors'
\lo_import '@RUN@/no_such_file.txt'
\lo_export 999999 '@RUN@/never.out'
\lo_unlink 999999
\lo_export
\lo_import
SELECT blob AS hello FROM doc WHERE id = 1 \gset
\lo_export :hello '@RUN@/no_such_dir/x.out'
\echo '-- an error inside a block aborts it'
BEGIN;
\lo_export 999999 '@RUN@/never.out'
\lo_import '@RUN@/hello.txt'
ROLLBACK;
\echo '-- permissions: another user cannot read it'
\c - reader
\lo_export :hello '@RUN@/reader.out'
\c - postgres
GRANT SELECT ON LARGE OBJECT :hello TO reader;
\c - reader
\lo_export :hello '@RUN@/reader.out'
\lo_unlink :hello
\c - postgres
--@ end psql

SELECT pg_read_binary_file('@RUN@/reader.out') = lo_get(blob) AS reader_got_it FROM doc WHERE id = 1;

--@ psql
\echo '-- unlink'
SELECT blob AS big FROM doc WHERE id = 2 \gset
\lo_unlink :big
\lo_list
SELECT count(*) FROM pg_largeobject WHERE loid = :big;
--@ end psql

SELECT d.id, d.blob IS NOT NULL AS has_oid, m.oid IS NOT NULL AS object_exists
FROM doc d LEFT JOIN pg_largeobject_metadata m ON m.oid = d.blob ORDER BY d.id;
SELECT oid, lomowner::regrole, lomacl FROM pg_largeobject_metadata ORDER BY oid;
