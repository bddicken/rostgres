-- psql's output formats and settings, over results that hold every kind of
-- value the server sends as text: NULLs, empty strings, wide and
-- multi-line text, tabs, non-ASCII, numerics, arrays, json, bytea,
-- composite values, and a result with no rows.  The layout is psql's; the
-- column names, types (alignment follows them) and values are the server's.

CREATE TYPE pair AS (a int, b text);
CREATE TABLE sample (
    id   int PRIMARY KEY,
    t    text,
    n    numeric,
    f    double precision,
    arr  int[],
    j    jsonb,
    b    bytea,
    p    pair
);
INSERT INTO sample VALUES
    (1, 'plain', 1234567.891, 1.5, '{1,2,3}', '{"k": "v", "n": [1, 2]}', '\x00ff10', ROW(1, 'one')),
    (2, NULL, NULL, NULL, NULL, NULL, NULL, NULL),
    (3, '', -0.5, 'NaN', '{}', '[]', '', ROW(NULL, '')),
    (4, E'two\nlines', 1e20, '-Infinity', '{{1,2},{3,4}}', '"just a string"', '\xdeadbeef', ROW(2, E'x\ny')),
    (5, E'tab\there, "quotes", <html> & ''single''', 42, 3.25, '{NULL,5}', 'null', 'abc'::bytea, ROW(3, 'a,b')),
    (6, 'Größe 日本 ☃', 0.000001, 1e-10, '{-1}', '{"ü": "ß"}', '\x', ROW(4, 'ünï')),
    (7, repeat('wide ', 30), 99999999999999999999.99, 1e300, '{7,7,7,7,7,7,7,7,7,7}', ('{"long": "' || repeat('j', 60) || '"}')::jsonb, decode(repeat('ab', 40), 'hex'), ROW(5, repeat('p', 50)));

------------------------------------------------------------------------------
-- \pset format, one after another.
------------------------------------------------------------------------------

--@ psql
\echo '-- aligned (the default), border 0, 1, 2'
SELECT id, t, n, f, arr, j, b, p FROM sample WHERE id <= 6 ORDER BY id;
\pset border 0
SELECT id, t, n, p FROM sample WHERE id IN (1, 2, 4) ORDER BY id;
\pset border 2
SELECT id, t, n, p FROM sample WHERE id IN (1, 2, 4) ORDER BY id;
\pset linestyle unicode
\pset unicode_border_linestyle double
SELECT id, t, n FROM sample WHERE id IN (1, 4, 6) ORDER BY id;
\pset linestyle old-ascii
SELECT id, t FROM sample WHERE id IN (1, 4) ORDER BY id;
\pset linestyle ascii
\pset border 1
\echo '-- unaligned, with separators of our own'
\pset format unaligned
SELECT id, t, n, arr, b FROM sample WHERE id <= 5 ORDER BY id;
\pset fieldsep ';'
\pset recordsep '|'
SELECT id, t FROM sample WHERE id <= 3 ORDER BY id;
\pset fieldsep '|'
\pset recordsep '\n'
\echo
\echo '-- csv'
\pset format csv
SELECT id, t, n, f, arr, j, b, p FROM sample ORDER BY id;
\pset csv_fieldsep ';'
SELECT id, t FROM sample WHERE id IN (3, 5) ORDER BY id;
\pset csv_fieldsep ','
\echo '-- html'
\pset format html
SELECT id, t, n, arr FROM sample WHERE id IN (1, 2, 4, 5) ORDER BY id;
\pset tableattr 'class="data"'
\pset title 'A title & more'
SELECT id, t FROM sample WHERE id = 5;
\T 'cellpadding="2"'
SELECT id FROM sample WHERE id = 1;
\T
\pset title
\echo '-- asciidoc'
\pset format asciidoc
SELECT id, t, n, p FROM sample WHERE id IN (1, 2, 4, 5) ORDER BY id;
\echo '-- latex, latex-longtable, troff-ms'
\pset format latex
SELECT id, t, n FROM sample WHERE id IN (1, 2, 5, 6) ORDER BY id;
\pset format latex-longtable
\pset border 3
SELECT id, t, n FROM sample WHERE id IN (1, 2, 5) ORDER BY id;
\pset border 1
\pset format troff-ms
SELECT id, t, n FROM sample WHERE id IN (1, 2, 4) ORDER BY id;
\echo '-- wrapped, at a fixed width'
\pset format wrapped
\pset columns 60
SELECT id, t, j FROM sample WHERE id IN (1, 4, 7) ORDER BY id;
\pset border 2
SELECT id, b, p FROM sample WHERE id = 7;
--@ end psql

------------------------------------------------------------------------------
-- Expanded output, NULLs, footers, titles, numericlocale.
------------------------------------------------------------------------------

--@ psql
\echo '-- \\x on'
\x
SELECT id, t, n, arr, p FROM sample WHERE id IN (2, 4) ORDER BY id;
\echo '-- \\x with a title, borders, and other formats'
\C 'Expanded'
\pset border 2
SELECT id, t, n FROM sample WHERE id IN (1, 4) ORDER BY id;
\C
\pset border 1
\pset format unaligned
SELECT id, t FROM sample WHERE id IN (1, 4) ORDER BY id;
\pset format csv
SELECT id, t FROM sample WHERE id IN (1, 4) ORDER BY id;
\pset format html
SELECT id, t FROM sample WHERE id = 1;
\pset format aligned
\pset xheader_width column
SELECT id, t FROM sample WHERE id = 7;
\pset xheader_width full
\echo '-- \\x with no rows'
SELECT id FROM sample WHERE id < 0;
\echo '-- \\x auto: expanded only when it does not fit'
\x auto
\pset columns 50
SELECT id, t FROM sample WHERE id <= 2 ORDER BY id;
SELECT id, t, j FROM sample WHERE id = 7;
\x off
\pset columns 0
\echo '-- \\pset null, footer, tuples_only'
\pset null '(null)'
SELECT id, t, n, arr FROM sample WHERE id IN (1, 2) ORDER BY id;
\pset footer off
SELECT id, t FROM sample WHERE id = 2;
\pset footer on
\pset tuples_only on
SELECT id, t FROM sample WHERE id IN (1, 2) ORDER BY id;
\t
\echo '-- \\a and \\t and \\f toggles together'
\a
\t
\f ':'
SELECT id, t, n FROM sample WHERE id IN (1, 2, 3) ORDER BY id;
\a
\t
\pset null ''
\echo '-- \\H toggles html'
\H
SELECT id, n FROM sample WHERE id = 1;
\H
\echo '-- numericlocale: digits grouped by the locale (C here)'
\pset numericlocale on
SELECT id, n, f FROM sample WHERE id IN (1, 3, 7) ORDER BY id;
\pset numericlocale off
\echo '-- a title with \\C'
\C 'Samples'
SELECT id FROM sample WHERE id = 1;
\C
\echo '-- results with no columns and no rows'
SELECT FROM sample WHERE id = 1;
SELECT id FROM sample WHERE false;
\pset format csv
SELECT FROM sample WHERE id = 1;
--@ end psql

------------------------------------------------------------------------------
-- The same results with the command-line forms.
------------------------------------------------------------------------------

--@ psql --csv
SELECT id, t, n, arr, j, p FROM sample ORDER BY id;
--@ end psql

--@ psql --tuples-only --no-align --field-separator=,
SELECT id, t, n FROM sample WHERE id <= 4 ORDER BY id;
--@ end psql

--@ psql --html
SELECT id, t, n FROM sample WHERE id IN (1, 2, 5) ORDER BY id;
--@ end psql

--@ psql --expanded --pset=null=<NULL>
SELECT id, t, n, b FROM sample WHERE id IN (2, 3) ORDER BY id;
--@ end psql

--@ psql --pset=format=asciidoc --pset=border=2
SELECT id, n FROM sample WHERE id IN (1, 2) ORDER BY id;
--@ end psql

--@ psql --record-separator=; --no-align
SELECT id FROM sample ORDER BY id;
--@ end psql

------------------------------------------------------------------------------
-- What psql echoes, and --quiet.
------------------------------------------------------------------------------

--@ psql --echo-all
-- a comment, echoed with everything else
SELECT id, t FROM sample WHERE id = 1;
\set ON_ERROR_STOP off
SELECT no_such_column FROM sample;
\echo 'after'
--@ end psql

--@ psql --echo-queries
-- not echoed
SELECT id FROM sample WHERE id = 1;
\set ON_ERROR_STOP off
SELECT no_such_column FROM sample;
SELECT 1 AS a \; SELECT 2 AS b;
--@ end psql

--@ psql --echo-errors
SELECT id FROM sample WHERE id = 1;
\set ON_ERROR_STOP off
SELECT no_such_column
FROM sample;
INSERT INTO sample (id) VALUES (1);
--@ end psql

--@ psql --quiet
SELECT id FROM sample WHERE id = 1;
INSERT INTO sample (id) VALUES (8);
UPDATE sample SET t = 'eight' WHERE id = 8;
\pset format csv
\x
\set ON_ERROR_STOP off
DELETE FROM sample WHERE id = 8 RETURNING id, t;
SELECT 1 / 0;
--@ end psql

--@ psql --echo-hidden
\lo_list
--@ end psql

--@ psql
\set ECHO queries
SELECT 'echoed by the variable' AS e;
\set ECHO errors
\set ON_ERROR_STOP off
SELECT 'not echoed', 1 / 0;
\set ECHO none
\set QUIET on
SELECT 'quiet' AS q;
CREATE TEMP TABLE quiet_t (v int);
\set QUIET off
\set ECHO_HIDDEN noexec
\lo_list
\set ECHO_HIDDEN off
\set SINGLELINE on
SELECT 'single line mode'
\set SINGLELINE off
SELECT id FROM sample WHERE id = 8;
--@ end psql
