-- psql's \copy, and plain COPY through psql: the COPY sub-protocol driven by
-- the client, in every direction.  Data goes to and from psql's standard
-- input and output, files in the cluster directory, and programs; in text,
-- csv, binary and json; with the options that change what the server
-- parses or writes.  Bad data is fed on purpose: rows that do not parse,
-- rows with too many or too few columns, rows that break a constraint, and
-- files that are not there.  After each block, ordinary statements look at
-- what it left behind: the rows loaded, and the files written (read back
-- by the server with pg_read_file).

CREATE TABLE item (
    id    int PRIMARY KEY,
    name  text NOT NULL,
    qty   int CHECK (qty >= 0),
    price numeric(8,2),
    tags  text[],
    note  text
);
CREATE TABLE item_copy (LIKE item INCLUDING ALL);
CREATE TABLE wide (k int, a text, b text, c text);

------------------------------------------------------------------------------
-- Text format, from the script itself and to standard output.
------------------------------------------------------------------------------

--@ psql
\echo '-- \\copy from stdin, text format'
\copy item from stdin
1	apple	10	1.50	{red,green}	\N
2	banana	0	0.25	{}	ripe
3	cherry	\N	12.00	\N	a\ttab and a\\backslash
4	dragon fruit	7	3.33	{"with space","with,comma"}	line one\nline two
\.
\echo '-- \\copy to stdout'
\copy item to stdout
\echo '-- \\copy to pstdout, a column list'
\copy item (id, name) to pstdout
\echo '-- \\copy with a query as the source'
\copy (SELECT id, upper(name), qty * price AS value FROM item WHERE qty IS NOT NULL ORDER BY id DESC) to stdout
--@ end psql

SELECT id, name, qty, price, tags, note, length(note) FROM item ORDER BY id;

-- pstdin is psql's own standard input: here, the same script.
--@ psql
\echo '-- \\copy from pstdin, a column list, defaults for the rest'
\copy item (id, name) from pstdin
5	elderberry
6	fig
\.
\echo '-- plain COPY FROM STDIN and COPY TO STDOUT, through psql'
COPY item (id, name, qty) FROM STDIN;
7	grape	70
8	honeydew	80
\.
COPY (SELECT id, name, qty FROM item WHERE id >= 5 ORDER BY id) TO STDOUT;
\echo '-- the row count psql sets'
\echo :ROW_COUNT
--@ end psql

SELECT id, name, qty, price, tags, note FROM item WHERE id >= 5 ORDER BY id;

------------------------------------------------------------------------------
-- CSV with its options.
------------------------------------------------------------------------------

--@ psql
\echo '-- csv out, header, force_quote on one column'
\copy item to stdout with (format csv, header, force_quote (name))
\echo '-- csv out, every column quoted, another delimiter and null'
\copy (SELECT id, name, qty, note FROM item ORDER BY id) to stdout with (format csv, delimiter ';', null 'NULL', force_quote *)
\echo '-- csv out, quote and escape of our own'
\copy (SELECT 1 AS id, 'say "hi"' AS a, 'it''s' AS b, 'a|b' AS c) to stdout with (format csv, quote '''', escape '\', delimiter '|')
\echo '-- the old syntax'
\copy (SELECT id, name FROM item WHERE id < 3 ORDER BY id) to stdout csv header
\echo '-- text out with a header'
\copy (SELECT id, name FROM item WHERE id < 3 ORDER BY id) to stdout with (header true)
--@ end psql

--@ psql
\echo '-- csv in, header skipped'
\copy wide from stdin with (format csv, header true)
k,a,b,c
1,"quoted, comma","",
2,"multi
line",x,"y ""z"""
\.
\echo '-- csv in, header matched against the column names'
\copy wide (k, a) from stdin with (format csv, header match)
k,a
3,three
\.
\echo '-- csv in, two header lines skipped'
\copy wide (k, b) from stdin with (format csv, header 2)
first header line
second header line
4,four
\.
\echo '-- csv in, force_not_null and force_null'
\copy wide from stdin with (format csv, force_not_null (b), force_null (c))
5,a,,""
6,"",,
\.
\echo '-- csv in, a null string and the default marker'
ALTER TABLE wide ALTER b SET DEFAULT 'the default';
\copy wide from stdin with (format csv, null 'NIL', default 'DEF')
7,NIL,DEF,NIL
8,x,NIL,DEF\N
\.
--@ end psql

SELECT k, a, b, c, a IS NULL AS a_null, b IS NULL AS b_null, c IS NULL AS c_null
FROM wide ORDER BY k;

-- Header problems and option conflicts: the server's errors as psql shows
-- them.
--@ psql
\set ON_ERROR_STOP off
\echo '-- header match with a wrong name'
\copy wide (k, a) from stdin with (format csv, header match)
k,wrong
8,eight
\.
\echo '-- header match with too few columns'
\copy wide (k, a) from stdin with (format csv, header match)
k
9,nine
\.
\echo '-- header match is for COPY FROM only'
\copy wide to stdout with (format csv, header match)
\echo '-- force_quote in COPY FROM, force_not_null in COPY TO'
\echo '-- (when a COPY FROM STDIN fails before it starts, psql skips its data)'
\copy wide from stdin with (format csv, force_quote (a))
10,skipped
\.
\copy wide to stdout with (format csv, force_not_null (a))
\echo '-- delimiter the same as quote'
\copy wide to stdout with (format csv, delimiter '"')
\echo '-- an option twice, an unknown option, an unknown format'
\copy wide to stdout with (format csv, format text)
\copy wide to stdout with (colour 'red')
\copy wide to stdout with (format xml)
\echo '-- a negative header count'
\copy wide from stdin with (format csv, header -1)
\.
\echo '-- no such column, no such table'
\copy wide (k, nope) to stdout
\copy nowhere to stdout
--@ end psql

SELECT count(*) FROM wide;

------------------------------------------------------------------------------
-- Files in the cluster directory.
------------------------------------------------------------------------------

--@ psql
\echo '-- to files in three formats'
\copy item to '@RUN@/item.txt'
\copy item to '@RUN@/item.csv' with (format csv, header)
\copy item to '@RUN@/item.bin' with (format binary)
\copy (SELECT id, name, tags FROM item WHERE id <= 4 ORDER BY id) to '@RUN@/item.json' with (format json)
--@ end psql

SELECT pg_read_file('@RUN@/item.txt');
SELECT pg_read_file('@RUN@/item.csv');
SELECT pg_read_file('@RUN@/item.json');
SELECT length(pg_read_binary_file('@RUN@/item.bin')),
       md5(pg_read_binary_file('@RUN@/item.bin')),
       substr(pg_read_binary_file('@RUN@/item.bin'), 1, 19) AS signature;

-- Each file back into an empty table: the same rows each time.
--@ psql
\echo '-- text file in'
\copy item_copy from '@RUN@/item.txt'
SELECT count(*) FROM item_copy;
TRUNCATE item_copy;
\echo '-- csv file in'
\copy item_copy from '@RUN@/item.csv' with (format csv, header match)
SELECT count(*) FROM item_copy;
TRUNCATE item_copy;
\echo '-- binary file in'
\copy item_copy from '@RUN@/item.bin' (format binary)
--@ end psql

SELECT 'missing' AS side, * FROM (TABLE item EXCEPT TABLE item_copy) a
UNION ALL
SELECT 'extra', * FROM (TABLE item_copy EXCEPT TABLE item) b
ORDER BY 1, 2;
SELECT id, name, qty, price, tags, note FROM item_copy ORDER BY id;

--@ psql
\set ON_ERROR_STOP off
\echo '-- json is for COPY TO only'
\copy item_copy from '@RUN@/item.json' with (format json)
\echo '-- json with force_array, and with header'
\copy (SELECT id, name FROM item WHERE id <= 2 ORDER BY id) to stdout with (format json, force_array)
\copy (SELECT id FROM item WHERE id = 1) to stdout with (format json, header)
\echo '-- a binary file read as text, a text file read as binary'
CREATE TEMP TABLE scratch (LIKE item);
\copy scratch from '@RUN@/item.bin'
\copy scratch from '@RUN@/item.txt' with (format binary)
\echo '-- a file that is not there, a directory that is not there'
\copy scratch from '@RUN@/no_such_file.txt'
\copy scratch to '@RUN@/no_such_dir/out.txt'
SELECT count(*) FROM scratch;
--@ end psql

-- Encodings: a file in LATIN1, written and read by naming the encoding.
CREATE TABLE word (id int, w text);
INSERT INTO word VALUES (1, 'café'), (2, 'Straße'), (3, 'naïve');

--@ psql
\set ON_ERROR_STOP off
\echo '-- out in LATIN1, back in as LATIN1'
\copy word to '@RUN@/word.latin1' with (encoding 'LATIN1')
CREATE TABLE word_back (id int, w text);
\copy word_back from '@RUN@/word.latin1' with (encoding 'LATIN1')
\echo '-- the same file read as UTF8 does not decode'
\copy word_back from '@RUN@/word.latin1' with (encoding 'UTF8')
\echo '-- a character LATIN1 cannot hold'
\copy (SELECT 'snowman ☃') to stdout with (encoding 'LATIN1')
\copy word to stdout with (encoding 'NO_SUCH_ENCODING')
--@ end psql

SELECT encode(pg_read_binary_file('@RUN@/word.latin1'), 'hex');
SELECT w.id, w.w, b.w = w.w AS same FROM word w JOIN word_back b USING (id) ORDER BY id;

------------------------------------------------------------------------------
-- Programs.
------------------------------------------------------------------------------

--@ psql
\echo '-- to a program that sorts, and to one that writes a file'
\copy (SELECT id, name FROM item ORDER BY id) to program 'sort -r'
\copy (SELECT id, name FROM item ORDER BY id) to program 'cat > @RUN@/from_program.txt'
\echo '-- from a program'
\copy item_copy (id, name) from program 'printf "100\thundred\n101\thundred and one\n"'
\copy item_copy (id, name) from program 'sed -e s/^/2/ @RUN@/from_program.txt'
\set ON_ERROR_STOP off
\echo '-- a program that fails, one that is not there'
\copy item_copy (id, name) from program 'exit 3'
\copy item_copy (id, name) from program 'no_such_program_here 2>/dev/null'
\copy (SELECT 1) to program 'exit 4'
--@ end psql

SELECT pg_read_file('@RUN@/from_program.txt');
SELECT id, name, qty FROM item_copy WHERE id >= 100 ORDER BY id;

------------------------------------------------------------------------------
-- Bad data.
------------------------------------------------------------------------------

CREATE TABLE strict_item (
    id    int PRIMARY KEY,
    qty   int NOT NULL CHECK (qty > 0),
    day   date,
    label varchar(5)
);

--@ psql
\set ON_ERROR_STOP off
\echo '-- a value that does not parse, on the third line'
\copy strict_item from stdin
1	1	2026-01-01	a
2	2	2026-01-02	b
3	three	2026-01-03	c
4	4	2026-01-04	d
\.
\echo '-- extra data, missing data'
\copy strict_item from stdin
1	1	2026-01-01	a	surplus
\.
\copy strict_item from stdin
1	1
\.
\echo '-- csv: an unterminated quoted field'
\copy strict_item from stdin with (format csv)
1,1,2026-01-01,"abc
\.
\echo '-- a check constraint, a not-null constraint, a unique key'
\copy strict_item from stdin
1	0	2026-01-01	a
\.
\copy strict_item from stdin
1	\N	2026-01-01	a
\.
\copy strict_item from stdin
1	1	2026-01-01	a
1	1	2026-01-01	a
\.
\echo '-- too long for the column, a date out of range'
\copy strict_item from stdin
1	1	2026-01-01	toolong
\.
\copy strict_item from stdin
1	1	2026-13-45	a
\.
\echo '-- invalid escape and invalid UTF8 in text format'
\copy strict_item (id, qty, label) from stdin
1	1	\xff
\.
\echo 'nothing above is left'
SELECT count(*) FROM strict_item;
--@ end psql

SELECT count(*) FROM strict_item;

-- on_error: skip what does not parse, or set it to NULL, and say so.
--@ psql
\set ON_ERROR_STOP off
\echo '-- on_error ignore, verbose'
\copy strict_item from stdin with (on_error ignore, log_verbosity verbose)
1	1	2026-01-01	a
2	two	2026-01-02	b
3	3	not a date	c
4	4	2026-01-04	d
\.
\echo '-- on_error ignore, silent'
\copy strict_item from stdin with (on_error ignore, log_verbosity silent)
5	five	2026-01-05	e
6	6	2026-01-06	f
\.
\echo '-- on_error ignore does not cover constraints'
\copy strict_item from stdin with (on_error ignore)
7	-7	2026-01-07	g
\.
\echo '-- reject_limit reached, and not reached'
\copy strict_item from stdin with (on_error ignore, reject_limit 1)
8	x	2026-01-08	h
9	y	2026-01-09	i
\.
\copy strict_item from stdin with (on_error ignore, reject_limit 2)
8	8	x	h
9	9	2026-01-09	i
\.
\echo '-- on_error set_null'
\copy strict_item from stdin with (on_error set_null, log_verbosity verbose)
10	10	not a date	j
11	11	2026-01-11	k
\.
\copy strict_item from stdin with (on_error set_null)
12	twelve	2026-01-12	l
\.
\echo '-- on_error with binary, on_error stop'
\copy strict_item from stdin with (format binary, on_error ignore)
\.
\copy strict_item from stdin with (on_error stop)
13	thirteen	2026-01-13	m
\.
--@ end psql

SELECT id, qty, day, label FROM strict_item ORDER BY id;

------------------------------------------------------------------------------
-- Transactions, freeze, where.
------------------------------------------------------------------------------

CREATE TABLE ledger (n int, kind text);

--@ psql
\set ON_ERROR_STOP off
\echo '-- inside a block that commits'
BEGIN;
\copy ledger from stdin
1	committed
2	committed
\.
INSERT INTO ledger VALUES (3, 'committed');
COMMIT;
\echo '-- inside a block that rolls back'
BEGIN;
\copy ledger from stdin
4	rolled back
\.
SELECT count(*) FROM ledger;
ROLLBACK;
\echo '-- a failed copy aborts the block'
BEGIN;
\copy ledger from stdin
5	ok
six	bad
\.
\copy ledger from stdin
7	after the failure
\.
COMMIT;
\echo '-- a savepoint around a failed copy'
BEGIN;
\copy ledger from stdin
8	kept
\.
SAVEPOINT s;
\copy ledger from stdin
nine	bad
\.
ROLLBACK TO SAVEPOINT s;
\copy ledger from stdin
10	kept too
\.
COMMIT;
\echo '-- freeze needs the table made or truncated in the same transaction'
\copy ledger from stdin with (freeze)
11	not frozen
\.
BEGIN;
CREATE TABLE frozen (n int, kind text);
\copy frozen from stdin with (freeze)
1	frozen
2	frozen
\.
COMMIT;
BEGIN;
TRUNCATE frozen;
\copy frozen from stdin with (freeze, format csv)
3,frozen again
\.
COMMIT;
\echo '-- where'
\copy ledger from stdin with (format csv) where n % 2 = 0
20,even
21,odd
22,even
\.
\copy ledger from stdin where kind = 'never'
23	x
\.
\copy ledger from stdin where no_such_column > 0
24	skipped
\.
\copy ledger to stdout where n > 0
--@ end psql

SELECT n, kind, xmin = (SELECT xmin FROM ledger WHERE n = 1) AS same_xact FROM ledger ORDER BY n;
SELECT n, kind FROM frozen ORDER BY n;
-- rows loaded with FREEZE carry the frozen bits; the ones before TRUNCATE
-- are gone with the old file
CREATE EXTENSION pageinspect;
SELECT lp, t_infomask & 768 AS frozen_bits, t_data
FROM heap_page_items(get_raw_page('frozen', 0)) ORDER BY lp;
SELECT lp, t_infomask & 768 AS frozen_bits
FROM heap_page_items(get_raw_page('ledger', 0)) ORDER BY lp;

------------------------------------------------------------------------------
-- A table copied out and back into another kind of object.
------------------------------------------------------------------------------

CREATE TABLE measure (
    id   int,
    at   timestamptz,
    val  double precision,
    doc  jsonb,
    raw  bytea,
    pt   point,
    span int4range
);
INSERT INTO measure
SELECT g,
       timestamptz '2026-01-01 00:00:00+00' + g * interval '37 minutes',
       g / 7.0,
       jsonb_build_object('g', g, 'odd', g % 2 = 1, 'name', repeat('n', g % 5)),
       decode(md5(g::text), 'hex'),
       point(g, -g),
       int4range(g, g + g % 4 + 1)
FROM generate_series(1, 3000) g;
CREATE TABLE measure_part (LIKE measure) PARTITION BY RANGE (id);
CREATE TABLE measure_part_1 PARTITION OF measure_part FOR VALUES FROM (MINVALUE) TO (1500);
CREATE TABLE measure_part_2 PARTITION OF measure_part FOR VALUES FROM (1500) TO (MAXVALUE);
CREATE MATERIALIZED VIEW measure_mv AS SELECT * FROM measure WHERE id % 3 = 0 ORDER BY id;

--@ psql
\echo '-- the table out in binary and in text, into the partitioned table'
\copy measure to '@RUN@/measure.bin' with (format binary)
\copy measure_part from '@RUN@/measure.bin' with (format binary)
\echo '-- a materialized view out, as a query and directly'
\copy (SELECT * FROM measure_mv ORDER BY id) to '@RUN@/mv.csv' with (format csv)
\copy measure_mv to '@RUN@/mv_direct.csv' with (format csv)
CREATE TABLE from_mv (LIKE measure);
\copy from_mv from '@RUN@/mv.csv' with (format csv)
\echo '-- a partitioned table out directly, the last rows of it'
\copy measure_part to program 'tail -n 2'
\echo '-- a view cannot be copied either way'
\set ON_ERROR_STOP off
CREATE VIEW measure_v AS SELECT id, val FROM measure;
\copy measure_v to stdout
\copy measure_v from stdin
1	1
\.
--@ end psql

-- (point has no equality operator: compare the rows as text)
SELECT 'missing' AS side, count(*) FROM (SELECT m::text FROM measure m EXCEPT SELECT p::text FROM measure_part p) a
UNION ALL
SELECT 'extra', count(*) FROM (SELECT p::text FROM measure_part p EXCEPT SELECT m::text FROM measure m) b;
SELECT tableoid::regclass, count(*), min(id), max(id) FROM measure_part GROUP BY 1 ORDER BY 1;
SELECT count(*), sum(id), md5(string_agg(f::text, '|' ORDER BY id)) FROM from_mv f;
SELECT md5(pg_read_file('@RUN@/mv.csv')) = md5(pg_read_file('@RUN@/mv_direct.csv')) AS same_csv,
       md5(pg_read_binary_file('@RUN@/measure.bin'));
SELECT id, at, val, doc, raw, pt, span FROM measure_part WHERE id IN (1, 1499, 1500, 3000) ORDER BY id;
