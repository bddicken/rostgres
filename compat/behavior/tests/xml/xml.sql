-- XML as an application keeps and reports it: a table of catalogue
-- documents is built with the constructors and from text, read back with
-- XPath and XMLTABLE, serialized, mapped to and from tables with the
-- *_to_xml functions and the xml2 module, copied out and in, and fed many
-- kinds of malformed input.  The error details come from libxml.
--
-- xml.c is not ported yet; the test is here for when it is.

-- The servers are built with libxml.
SELECT xml_is_well_formed('<a/>'), '<a>1</a>'::xml, xmlparse(document '<a/>') IS DOCUMENT;

--------------------------------------------------------------------------
-- The documents
--------------------------------------------------------------------------

CREATE TABLE books (
    id        int PRIMARY KEY,
    title     text NOT NULL,
    author    text,
    lang      text,
    published date,
    added     timestamptz,
    price     numeric(8,2),
    rating    float8,
    in_stock  bool,
    tags      text[],
    cover     bytea,
    note      varchar(40)
);

INSERT INTO books
SELECT g,
       (ARRAY['Dune', 'Emma', 'Ulysses', 'Beloved', 'Middlemarch', 'Kokoro', 'Solaris', 'Ficciones'])[1 + g % 8]
           || ' ' || g || CASE WHEN g % 9 = 0 THEN ' & <sons>' ELSE '' END,
       CASE WHEN g % 7 = 0 THEN NULL ELSE (ARRAY['Herbert', 'Austen', 'Joyce', 'Morrison', 'Eliot', 'Sōseki', 'Lem', 'Borges'])[1 + g % 8] END,
       (ARRAY['en', 'fr', 'ja', 'pl', 'es'])[1 + g % 5],
       date '1950-01-01' + g * 97,
       timestamptz '2020-01-01 08:00:00+00' + g * interval '13 days 5 hours 7 minutes',
       round(g * 3.17 % 60 + 4.99, 2),
       CASE WHEN g % 6 = 0 THEN NULL ELSE (g % 50) / 10.0 END,
       g % 3 <> 0,
       CASE WHEN g % 4 = 0 THEN '{}' ELSE ARRAY['t' || g % 5, 'genre "' || g % 3 || '"'] END,
       CASE WHEN g % 5 = 0 THEN NULL ELSE decode(substr(md5(g::text), 1, 2 + 2 * (g % 6)), 'hex') END,
       CASE g % 4 WHEN 0 THEN 'a < b' WHEN 1 THEN 'it''s "quoted"' WHEN 2 THEN NULL ELSE ']]> end' END
FROM generate_series(1, 60) g;

CREATE TABLE xdocs (id int PRIMARY KEY, kind text NOT NULL, body xml);

-- Twenty catalogues built with the constructors, five books each, with a
-- namespaced price.
INSERT INTO xdocs
SELECT c, 'catalog',
       xmlelement(name catalog,
                  xmlattributes(c AS no, 'region-' || c % 3 AS region, 'http://example.com/price' AS "xmlns:p"),
                  (SELECT xmlagg(xmlelement(name book,
                                     xmlattributes(b.id AS id, b.lang AS lang, b.in_stock AS stock),
                                     xmlforest(b.title AS title, b.author AS author, b.published AS published),
                                     xmlelement(name "p:price", xmlattributes('EUR' AS currency), b.price),
                                     xmlelement(name tags, (SELECT xmlagg(xmlelement(name tag, t)) FROM unnest(b.tags) t)),
                                     CASE WHEN b.note IS NOT NULL THEN xmlelement(name note, b.note) END)
                                 ORDER BY b.id)
                   FROM books b WHERE (b.id - 1) / 3 = c - 1))
FROM generate_series(1, 20) c;

-- Atom feeds in a default namespace, written as text.
INSERT INTO xdocs
SELECT 100 + f, 'feed',
       ('<feed xmlns="http://www.w3.org/2005/Atom" xmlns:x="urn:extra"><title>Feed ' || f || '</title>'
        || (SELECT string_agg('<entry x:rank="' || e || '"><id>urn:e:' || f || ':' || e || '</id><updated>'
                              || to_char(timestamp '2024-03-01 10:00' + (f * 10 + e) * interval '7 hours', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')
                              || '</updated><summary>' || CASE WHEN e % 2 = 0 THEN 'even &amp; ' ELSE 'odd ' END || e || '</summary></entry>', '' ORDER BY e)
            FROM generate_series(1, f % 4 + 1) e)
        || '</feed>')::xml
FROM generate_series(1, 8) f;

-- The odd ones.
INSERT INTO xdocs VALUES
 (201, 'odd', 'just text, no element'),
 (202, 'odd', 'text <b>bold</b> and <i>italic</i> mixed'),
 (203, 'odd', ''),
 (204, 'odd', '   '),
 (205, 'odd', '<a><![CDATA[<not> & markup]]></a>'),
 (206, 'odd', '<a><!-- a comment --><?php echo 1; ?>tail</a>'),
 (207, 'odd', '<a>&lt;&gt;&amp;&quot;&apos;&#65;&#x42;&#x1F600;</a>'),
 (208, 'odd', '<!DOCTYPE a [<!ENTITY who "world"><!ATTLIST a lang CDATA "en">]><a>hello &who;</a>'),
 (209, 'odd', '<!DOCTYPE a [<!ENTITY e SYSTEM "file:///etc/passwd">]><a>&e;</a>'),
 (210, 'odd', '<?xml version="1.0" encoding="ISO-8859-1"?><a>é</a>'),
 (211, 'odd', '<?xml version="1.0" standalone="yes"?><a/>'),
 (212, 'odd', '<a xmlns:p="urn:p"><q:b/></a>'),
 (213, 'odd', '<r>  <x> spaced </x>  <y/>  </r>'),
 (214, 'odd', NULL);

INSERT INTO xdocs
SELECT 220, 'odd', xmlelement(name big, xmlagg(xmlelement(name i, xmlattributes(g AS n), md5(g::text)) ORDER BY g))
FROM generate_series(1, 3000) g
UNION ALL
SELECT 221, 'odd', (repeat('<d>', 200) || 'deep' || repeat('</d>', 200))::xml;

SELECT kind, count(*), count(body), sum(octet_length(body::text)) FROM xdocs GROUP BY kind ORDER BY kind;

SELECT id, body FROM xdocs WHERE id IN (1, 2, 101, 102) ORDER BY id;

SELECT id, body, body IS DOCUMENT AS doc, xml_is_well_formed_document(body::text) AS wf_doc,
       xml_is_well_formed_content(body::text) AS wf_content
FROM xdocs WHERE kind = 'odd' AND id < 220 ORDER BY id;

SELECT id, octet_length(body::text), body IS DOCUMENT, (xpath('count(//i)', body))[1]::text,
       (xpath('/big/i[last()]/@n', body))[1]::text, (xpath('string(//d[last()])', body))[1]::text
FROM xdocs WHERE id IN (220, 221) ORDER BY id;

--------------------------------------------------------------------------
-- Input, output, XMLPARSE, XMLSERIALIZE, xmloption
--------------------------------------------------------------------------

SELECT XMLPARSE(DOCUMENT '<a> <b>x</b> </a>'), XMLPARSE(CONTENT 'x <b>y</b> z'),
       XMLPARSE(DOCUMENT '<a> <b>x</b> </a>' PRESERVE WHITESPACE),
       XMLPARSE(DOCUMENT '<a> <b>x</b> </a>' STRIP WHITESPACE),
       XMLPARSE(CONTENT '  <a> <b/> </a>  ' STRIP WHITESPACE),
       XMLPARSE(DOCUMENT NULL);

--@ error 2200M
SELECT XMLPARSE(DOCUMENT 'x <b>y</b> z');

--@ error 2200M
SELECT XMLPARSE(DOCUMENT '<a/><b/>');

SELECT XMLSERIALIZE(DOCUMENT body AS text), XMLSERIALIZE(CONTENT body AS varchar(2000)),
       XMLSERIALIZE(DOCUMENT body AS text INDENT), XMLSERIALIZE(DOCUMENT body AS text NO INDENT)
FROM xdocs WHERE id IN (1, 101) ORDER BY id;

SELECT id, XMLSERIALIZE(CONTENT body AS text INDENT) FROM xdocs WHERE kind = 'odd' AND id < 220 ORDER BY id;

--@ error 2200L
SELECT XMLSERIALIZE(DOCUMENT body AS text) FROM xdocs WHERE id = 202;

--@ error 42846
SELECT XMLSERIALIZE(DOCUMENT body AS int) FROM xdocs WHERE id = 1;

--@ error 22001
SELECT XMLSERIALIZE(CONTENT body AS varchar(10)) FROM xdocs WHERE id = 1;

SELECT XMLSERIALIZE(CONTENT '<a><b>1</b><c/></a>'::xml AS character varying INDENT),
       XMLSERIALIZE(CONTENT 'top <a><b>1</b></a> tail'::xml AS text INDENT),
       XMLSERIALIZE(CONTENT '<?xml version="1.0"?><a><b/></a>'::xml AS text INDENT);

SHOW xmloption;

SET xmloption = document;

SELECT '<a/>'::xml, xml_is_well_formed('text'), xml_is_well_formed('<a/>');

--@ error 2200M
SELECT 'text <b/>'::xml;

--@ error 2200M
INSERT INTO xdocs VALUES (230, 'odd', 'two <roots/> <here/>');

SELECT xmlparse(content 'still <ok/>');

RESET xmloption;

SELECT 'text <b/>'::xml, xml_is_well_formed('text'), xml_is_well_formed('<a');

-- Malformed input of many kinds.
--@ error 2200N
SELECT '<a>'::xml;

--@ error 2200N
SELECT '<a></b>'::xml;

--@ error 2200N
SELECT '<a x="1" x="2"/>'::xml;

--@ error 2200N
SELECT '<a>&undefined;</a>'::xml;

--@ error 2200N
SELECT '<a b=1/>'::xml;

--@ error 2200N
SELECT '<1a/>'::xml;

--@ error 2200N
SELECT '<a>&#0;</a>'::xml;

--@ error 2200N
SELECT '<a><![CDATA[never closed</a>'::xml;

--@ error 2200N
SELECT '<a><!-- bad -- comment --></a>'::xml;

SELECT '<?xml version="2.0"?><a/>'::xml;

--@ error 2200M
SELECT XMLPARSE(DOCUMENT '<?xml version="1.0" encoding="bogus-enc"?><a/>');

--@ error 2200N
SELECT '<a>x</a> <?xml version="1.0"?>'::xml;

--@ error 2200N
SELECT (repeat('<d>', 300) || repeat('</d>', 300))::xml;

--@ error 2200M
SELECT XMLPARSE(DOCUMENT '<!DOCTYPE a [<!ELEMENT a (b)>]><a><c/></a');

SELECT xml_is_well_formed(t), xml_is_well_formed_document(t), xml_is_well_formed_content(t)
FROM (VALUES ('<a/>'), ('a'), ('<a>'), ('<a/><b/>'), (''), ('<?xml version="1.0"?><a/>'), ('&amp;'), ('&x;'), ('<a xmlns:p="u"><q:b/></a>')) v(t)
ORDER BY t;

--------------------------------------------------------------------------
-- Constructors
--------------------------------------------------------------------------

SELECT xmlelement(name book, xmlattributes(id, title AS "the title", in_stock), author, ' / ', published, ' / ', price),
       xmlelement(name "odd name:x", xmlattributes(note AS "a b")),
       xmlforest(title, author, rating, tags, added AS "when"),
       xmlelement(name e, rating, in_stock, tags, note)
FROM books WHERE id IN (1, 2, 3, 4, 6, 7, 9) ORDER BY id;

SELECT xmlelement(name d, date '2024-02-29'), xmlelement(name ts, timestamp '2024-02-29 23:59:59.123456'),
       xmlelement(name tz, timestamptz '2024-02-29 23:59:59+05:30'), xmlelement(name iv, interval '1 year 2 days 03:04:05'),
       xmlelement(name n, 123456789012345678901234567890.5::numeric),
       xmlelement(name f, 1e-300::float8, ' ', 'NaN'::float8), xmlelement(name b, true, false),
       xmlelement(name a, ARRAY[[1, 2], [3, 4]]), xmlelement(name r, row(1, 'x y', NULL)),
       xmlelement(name j, '{"a": "<b>"}'::jsonb), xmlelement(name nothing), xmlelement(name nul, NULL),
       xmlelement(name x, xmlattributes(NULL AS gone, '' AS empty, '<&>"''' AS esc)),
       xmlelement(name esc, '<tag> & "quotes" ''apos''');

--@ error 22008
SELECT xmlelement(name inf, timestamptz '-infinity');

--@ error 22008
SELECT xmlforest(date '2024-01-01' AS ok, date 'infinity' AS inf);

SET timezone = 'Asia/Kolkata';

SELECT id, xmlelement(name added, added), xmlforest(added, published) FROM books WHERE id <= 3 ORDER BY id;

RESET timezone;

SHOW xmlbinary;

SELECT id, xmlelement(name cover, cover), xmlforest(cover) FROM books WHERE id IN (1, 2, 5, 11) ORDER BY id;

SET xmlbinary = hex;

SELECT id, xmlelement(name cover, cover), xmlforest(cover) FROM books WHERE id IN (1, 2, 5, 11) ORDER BY id;

SELECT xmlelement(name big, decode(repeat('ff00', 40), 'hex'));

RESET xmlbinary;

SELECT xmlelement(name big, decode(repeat('ff00', 40), 'hex'));

SELECT xmlconcat('<a/>', '<b>x</b>', NULL, 'text'), xmlconcat(NULL, NULL),
       xmlconcat('<?xml version="1.1"?><a/>', '<?xml version="1.1" standalone="no"?><b/>'),
       xmlconcat('<?xml version="1.0" standalone="yes"?><a/>', '<b/>');

SELECT xmlcomment('a comment'), xmlcomment(''), xmlcomment(NULL), xmlcomment('- leading dash');

--@ error 2200S
SELECT xmlcomment('ends with dash-');

--@ error 2200S
SELECT xmlcomment('has -- double dash');

SELECT xmlpi(name php, 'echo 1;'), xmlpi(name app), xmlpi(name app, NULL), xmlpi(name app, '  leading spaces');

--@ error 2200T
SELECT xmlpi(name xml, 'version="1.0"');

--@ error 2200T
SELECT xmlpi(name app, 'contains ?> marker');

SELECT xmlroot('<a/>', version '1.0', standalone yes), xmlroot('<a/>', version no value, standalone no),
       xmlroot('<?xml version="1.1"?><a/>', version '1.0', standalone no value), xmlroot(xmlelement(name b), version '1.1'),
       xmlroot(NULL, version '1.0');

SELECT xmltext('a<b&c>"'), xmltext(''), xmltext(NULL), xmlelement(name w, xmltext(']]>'));

SELECT b.lang, xmlagg(xmlelement(name t, b.title) ORDER BY b.title DESC) FILTER (WHERE b.id % 2 = 0),
       xmlagg(xmlelement(name id, b.id) ORDER BY b.id)
FROM books b WHERE b.id <= 20 GROUP BY b.lang ORDER BY b.lang;

SELECT xmlagg(x) FROM (VALUES ('<a/>'::xml), (NULL), ('text'), ('<b/>')) v(x);

--------------------------------------------------------------------------
-- XPath
--------------------------------------------------------------------------

SELECT id, xpath('/catalog/book/title/text()', body) AS titles,
       xpath('/catalog/book/@id', body) AS ids,
       xpath('count(/catalog/book)', body) AS n,
       xpath('/catalog/book[1]/p:price', body, ARRAY[ARRAY['p', 'http://example.com/price']]) AS price,
       xpath('sum(/catalog/book/p:price)', body, '{{p,http://example.com/price}}') AS total,
       xpath('/catalog/book/tags/tag[2]/text()', body) AS second_tags,
       xpath('boolean(/catalog/book[@stock="false"])', body) AS any_out,
       xpath('string(/catalog/@region)', body) AS region
FROM xdocs WHERE kind = 'catalog' AND id <= 6 ORDER BY id;

SELECT id, xpath('/a:feed/a:entry/a:id/text()', body, ARRAY[ARRAY['a', 'http://www.w3.org/2005/Atom']]) AS ids,
       xpath('//a:entry[@x:rank > 2]/a:summary', body, ARRAY[ARRAY['a', 'http://www.w3.org/2005/Atom'], ARRAY['x', 'urn:extra']]) AS ranked,
       xpath('/feed/title', body) AS no_ns, xpath('name(/*)', body) AS root, xpath('local-name(/*/*[2])', body) AS second,
       xpath('namespace-uri(/*)', body) AS ns
FROM xdocs WHERE kind = 'feed' ORDER BY id;

SELECT id, xpath('/a/text()', body), xpath('/a/node()', body), xpath('//comment()', body), xpath('//processing-instruction()', body),
       xpath('/a/@lang', body), xpath('string(/a)', body), xpath('/', body) IS NOT NULL
FROM xdocs WHERE id BETWEEN 205 AND 211 ORDER BY id;

--@ error 2200M
SELECT xpath('/a', body) FROM xdocs WHERE id = 212;

SELECT xpath('/r/x', body), xpath('/r/node()', body), xpath('normalize-space(/r/x)', body), xpath('count(/r/node())', body)
FROM xdocs WHERE id = 213;

-- XPath on content fragments, numbers and booleans.
--@ error 2200M
SELECT xpath('//b/text()', body) FROM xdocs WHERE id = 202;

SELECT xpath('1 div 3', '<a/>'), xpath('1 div 0', '<a/>'), xpath('-1 div 0', '<a/>'), xpath('0 div 0', '<a/>'),
       xpath('"str"', '<a/>'), xpath('true()', '<a/>'), xpath('2 = 2.0', '<a/>'), xpath('concat("a", 1, true())', '<a/>'),
       xpath('//b/text()', '<r>x<b>1</b><b/><b>2</b></r>'), xpath('/r/node()', '<r>x<!--c--><?p d?><b/></r>');

SELECT id, xpath_exists('/catalog/book[author="Lem"]', body), xpath_exists('//p:price[. > 50]', body, ARRAY[ARRAY['p', 'http://example.com/price']]),
       xmlexists('/catalog/book[tags/tag = ''t3'']' PASSING BY REF body),
       xmlexists('//book[@lang="ja"]' PASSING BY VALUE body BY VALUE)
FROM xdocs WHERE kind = 'catalog' ORDER BY id;

SELECT count(*) FILTER (WHERE CASE WHEN body IS DOCUMENT THEN xmlexists('//book' PASSING body) END) AS with_books,
       count(*) FILTER (WHERE CASE WHEN body IS DOCUMENT THEN xmlexists('/*' PASSING body) END) AS with_root,
       count(*) FILTER (WHERE body IS NOT DOCUMENT) AS fragments, count(*) FILTER (WHERE body IS NULL) AS nulls
FROM xdocs WHERE id <> 212;

--@ error 2200M
SELECT count(*) FROM xdocs WHERE xmlexists('//book' PASSING body);

--@ error 10608
SELECT xpath('/catalog/book[', body) FROM xdocs WHERE id = 1;

--@ error 10608
SELECT xpath('//q:b', body) FROM xdocs WHERE id = 1;

--@ error 22000
SELECT xpath('/a', '<a/>', ARRAY['p', 'urn:p']);

--@ error 22004
SELECT xpath('/a', '<a/>', ARRAY[ARRAY['p', NULL]]);

--@ error 10608
SELECT xpath('', '<a/>');

--@ error 2200N
SELECT xmlexists('//x' PASSING 'not xml <');

--------------------------------------------------------------------------
-- XMLTABLE
--------------------------------------------------------------------------

SELECT d.id AS doc, x.*
FROM xdocs d,
     XMLTABLE(XMLNAMESPACES('http://example.com/price' AS p), '/catalog/book' PASSING d.body
              COLUMNS ord FOR ORDINALITY,
                      id int PATH '@id',
                      title text,
                      author text DEFAULT '(unknown)',
                      lang char(2) PATH '@lang',
                      stock bool PATH '@stock',
                      published date,
                      price numeric(8,2) PATH 'p:price',
                      currency text PATH 'p:price/@currency',
                      ntags int PATH 'count(tags/tag)',
                      first_tag text PATH 'tags/tag[1]',
                      tags xml PATH 'tags',
                      note text PATH 'note/text()',
                      has_note bool PATH 'boolean(note)') x
WHERE d.kind = 'catalog' AND d.id <= 4
ORDER BY d.id, x.ord;

SELECT d.id, x.*
FROM xdocs d,
     XMLTABLE(XMLNAMESPACES('http://www.w3.org/2005/Atom' AS a, 'urn:extra' AS e), '/a:feed/a:entry' PASSING BY REF d.body
              COLUMNS n FOR ORDINALITY,
                      rank int PATH '@e:rank',
                      id text PATH 'a:id',
                      updated timestamp PATH 'a:updated',
                      updated_tz timestamptz PATH 'a:updated',
                      summary text PATH 'a:summary',
                      feed text PATH '../a:title',
                      whole xml PATH '.') x
WHERE d.kind = 'feed' AND d.id <= 104
ORDER BY d.id, x.n;

-- Row and column paths of every kind; constant documents.
SELECT * FROM XMLTABLE('/r/i' PASSING '<r><i a="1">x<j>y</j></i><i a="2"/><i>  <j>z</j><j>w</j></i><i a="04">0</i></r>'
                       COLUMNS n FOR ORDINALITY, a text PATH '@a', a_int int PATH '@a', txt text PATH 'text()',
                       j text PATH 'j[1]', all_j xml PATH 'j', str text PATH 'string(.)', cnt float8 PATH 'count(j)',
                       self xml PATH '.' , name text PATH 'name()');

--@ error 10608
SELECT * FROM XMLTABLE('/r/i' PASSING '<r><i/><i/></r>' COLUMNS pos int PATH 'position()');

SELECT * FROM XMLTABLE('//text()' PASSING '<a>one<b>two</b>three</a>' COLUMNS t text PATH '.', n FOR ORDINALITY);

SELECT * FROM XMLTABLE('/a/@*' PASSING '<a x="1" y="2" z="3"/>' COLUMNS v int PATH '.', nm text PATH 'name()');

SELECT * FROM XMLTABLE('/nothing' PASSING '<a/>' COLUMNS x int);

SELECT * FROM XMLTABLE('/r/v' PASSING '<r><v>12</v><v>3.5</v><v>1e3</v><v>-0</v><v>  7  </v></r>'
                       COLUMNS t text PATH '.', n numeric PATH '.' DEFAULT -1, b text PATH 'boolean(text())');

--@ error 22P02
SELECT * FROM XMLTABLE('/r/v' PASSING '<r><v>true</v></r>' COLUMNS n numeric PATH '.' DEFAULT -1);

--@ error 22P02
SELECT * FROM XMLTABLE('/r/v' PASSING '<r><v>12</v><v>x</v></r>' COLUMNS n int PATH '.');

--@ error 21000
SELECT * FROM XMLTABLE('/r/v' PASSING '<r><v><a>1</a><a>2</a></v></r>' COLUMNS a int PATH 'a');

--@ error 22004
SELECT * FROM XMLTABLE('/r/v' PASSING '<r><v k="1"/><v/></r>' COLUMNS k int PATH '@k' NOT NULL);

SELECT * FROM XMLTABLE('/r/v' PASSING '<r><v k="1"/><v/></r>' COLUMNS k int PATH '@k' NOT NULL DEFAULT 0);

--@ error 0A000
SELECT * FROM xdocs d, XMLTABLE(XMLNAMESPACES(DEFAULT 'http://www.w3.org/2005/Atom'), '/feed' PASSING d.body COLUMNS t text PATH 'title') x;

--@ error 42601
SELECT * FROM XMLTABLE('/a' PASSING '<a/>' COLUMNS x int, x text);

--@ error 42601
SELECT * FROM XMLTABLE('/a' PASSING '<a/>' COLUMNS n FOR ORDINALITY, m FOR ORDINALITY);

--@ error 10608
SELECT * FROM XMLTABLE('' PASSING '<a/>' COLUMNS x int);

--@ error 10608
SELECT * FROM XMLTABLE('/a[' PASSING '<a/>' COLUMNS x int);

--@ error 10608
SELECT * FROM XMLTABLE('/a' PASSING '<a/>' COLUMNS x int PATH '');

SELECT * FROM XMLTABLE('/a' PASSING NULL COLUMNS x int);

-- A view over the catalogues, deparsed and planned, then a report from it.
CREATE VIEW catalog_books AS
SELECT d.id AS catalog, x.*
FROM xdocs d,
     XMLTABLE(XMLNAMESPACES('http://example.com/price' AS p), '/catalog/book' PASSING BY VALUE d.body
              COLUMNS pos FOR ORDINALITY,
                      book_id int PATH '@id' NOT NULL,
                      title varchar(60) PATH 'title',
                      author text PATH 'author' DEFAULT 'anonymous',
                      price numeric PATH 'p:price' DEFAULT 0,
                      published date PATH 'published',
                      tags xml PATH 'tags/tag') x
WHERE d.kind = 'catalog';

SELECT pg_get_viewdef('catalog_books'::regclass, true);

EXPLAIN (VERBOSE, COSTS OFF) SELECT author, count(*), sum(price) FROM catalog_books GROUP BY author;

EXPLAIN SELECT * FROM catalog_books WHERE price > 30;

SELECT author, count(*), sum(price), min(published), max(title) FROM catalog_books GROUP BY author ORDER BY author;

SELECT c.catalog, c.book_id, c.title, b.title = c.title AS same_title, b.price = c.price AS same_price
FROM catalog_books c JOIN books b ON b.id = c.book_id
WHERE c.catalog IN (3, 17) ORDER BY c.catalog, c.pos;

-- XMLTABLE joined to itself: books in two catalogues by the same author.
SELECT a.author, a.catalog AS c1, b.catalog AS c2, count(*)
FROM catalog_books a JOIN catalog_books b ON a.author = b.author AND a.catalog < b.catalog AND b.catalog = a.catalog + 8
GROUP BY 1, 2, 3 ORDER BY 1, 2, 3;

--------------------------------------------------------------------------
-- Mapping tables and queries to XML
--------------------------------------------------------------------------

CREATE SCHEMA shop;

CREATE TABLE shop.items (
    id        int PRIMARY KEY,
    "Item Name" text,
    price     numeric(6,2),
    weight    float4,
    added     timestamptz,
    day       date,
    at        time,
    ok        bool,
    tags      text[],
    blob      bytea,
    span      interval,
    uid       uuid,
    code      char(4),
    doc       xml
);

INSERT INTO shop.items VALUES
 (1, 'Lamp & <shade>', 19.99, 1.5, '2024-01-02 03:04:05+00', '2024-01-02', '03:04:05', true, '{a,"b c"}', '\x00ff10', '1 day 02:00', 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11', 'L1', '<spec watts="40"/>'),
 (2, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL),
 (3, 'Ωmega "quoted"', 0.5, -0.0, '1999-12-31 23:59:59.5+00', 'infinity', '23:59:59.999', false, '{}', '\x', '-3 mons', '00000000-0000-0000-0000-000000000000', 'Z', 'plain text');

CREATE TABLE shop.tiny (k int, v text);
INSERT INTO shop.tiny VALUES (1, 'one'), (2, NULL);

--@ error 22008
SELECT table_to_xml('shop.items', true, false, '');

UPDATE shop.items SET day = '2000-01-01' WHERE id = 3;

SELECT table_to_xml('shop.items', true, false, '');

SELECT table_to_xml('shop.items', false, true, 'http://example.com/items');

SELECT query_to_xml('SELECT id, "Item Name", price, tags FROM shop.items ORDER BY id', true, false, '');

SELECT query_to_xml('SELECT k, v, k * 2 AS "2x" FROM shop.tiny ORDER BY k', false, true, 'urn:q');

SELECT table_to_xmlschema('shop.items', true, false, '');

SELECT table_to_xmlschema('shop.tiny', false, true, 'urn:t');

SELECT query_to_xml_and_xmlschema('SELECT k, v FROM shop.tiny ORDER BY k', true, true, 'urn:both');

SELECT table_to_xml_and_xmlschema('shop.tiny', false, false, '');

SELECT schema_to_xml('shop', true, false, '');

SELECT schema_to_xmlschema('shop', false, true, 'urn:s');

BEGIN;

DECLARE c CURSOR FOR SELECT id, "Item Name", ok, uid FROM shop.items ORDER BY id;

SELECT cursor_to_xml('c', 2, true, false, '');

SELECT cursor_to_xml('c', 2, false, true, 'urn:cur');

SELECT cursor_to_xml('c', 2, true, true, '');

SELECT cursor_to_xmlschema('c', true, false, '');

--@ error 34000
SELECT cursor_to_xml('no_such_cursor', 1, true, false, '');

ROLLBACK;

SET xmlbinary = hex;

SELECT query_to_xml('SELECT blob FROM shop.items ORDER BY id', true, true, '');

RESET xmlbinary;

--@ error 42P01
SELECT table_to_xml('shop.missing', true, false, '');

--@ error 42P01
SELECT query_to_xml('SELECT * FROM nowhere', true, false, '');

--@ error 0A000
SELECT query_to_xml('DELETE FROM shop.tiny', true, false, '');

--------------------------------------------------------------------------
-- The xml2 module
--------------------------------------------------------------------------

CREATE EXTENSION xml2;

SELECT id, xpath_string(body::text, '/catalog/book[1]/title'), xpath_number(body::text, 'count(//book)'),
       xpath_bool(body::text, '//book[@lang="pl"]'), xpath_nodeset(body::text, '//tag', 'all', 'one'),
       xpath_list(body::text, '//book/@id'), xpath_list(body::text, '//book/@lang', ' | ')
FROM xdocs WHERE kind = 'catalog' AND id <= 4 ORDER BY id;

SELECT t.* FROM xpath_table('id', 'body::text', 'xdocs', '/catalog/book/@id|/catalog/book/title|/catalog/book/author',
                            'kind = ''catalog'' AND id <= 3')
  AS t(doc int, book int, title text, author text)
ORDER BY t.doc, t.book;

SELECT xslt_process('<r><i>b</i><i>a</i></r>',
  '<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">'
  '<xsl:output method="xml" omit-xml-declaration="yes"/>'
  '<xsl:param name="p"/><xsl:param name="q"/>'
  '<xsl:template match="/"><out p="{$p}" q="{$q}"><xsl:for-each select="r/i"><xsl:sort select="."/><x><xsl:value-of select="."/></x></xsl:for-each></out></xsl:template>'
  '</xsl:stylesheet>', 'p=''hello'',q=2+3');

SELECT xpath_string('<a>&amp;</a>', '/a'), xpath_number('<a>x</a>', '/a'), xpath_bool('<a/>', '/b');

SELECT xpath_string('<a>', '/a'), xpath_list('<a><b>1</b><b>2</b>', '//b');

--------------------------------------------------------------------------
-- Changes, COPY, parameters and binary results
--------------------------------------------------------------------------

UPDATE xdocs SET body = xmlelement(name catalog, xmlattributes(id AS no, 'closed' AS region))
WHERE id = 20 RETURNING id, body;

UPDATE xdocs SET body = XMLPARSE(DOCUMENT '<catalog no="19" region="sold out"><book id="57"><title>' || id || '</title></book></catalog>')
WHERE id = 19 RETURNING body;

SELECT count(*) FROM catalog_books;

CREATE TABLE xcopy (id int, body xml);

COPY (SELECT id, body FROM xdocs WHERE id IN (1, 101, 202, 205, 207, 208, 210, 213, 214) ORDER BY id) TO '@RUN@/xdocs.txt';

COPY xcopy FROM '@RUN@/xdocs.txt';

-- The output function drops an encoding declaration, so 210 comes back without it.
SELECT c.id, c.body::text = d.body::text AS same, CASE WHEN c.id = 210 THEN c.body::text END
FROM xcopy c JOIN xdocs d USING (id) ORDER BY c.id;

COPY (SELECT id, body FROM xdocs WHERE id IN (205, 207, 213, 214) ORDER BY id) TO STDOUT;

COPY xcopy FROM STDIN;
900	<ok>tab\tand "quotes"</ok>
901	\N
902	plain text &amp; more
\.

--@ error 2200N
COPY xcopy FROM STDIN;
903	<broken>
\.

SELECT id, body FROM xcopy WHERE id >= 900 ORDER BY id;

--@ bind '<p><q n="1">one</q><q n="2">two</q></p>' /p/q/@n
SELECT $1::xml, xpath($2, $1::xml), xmlexists($2 PASSING BY VALUE ($1::xml));

--@ bind '<p>unclosed'
--@ error 2200N
SELECT $1::xml;

--@ bind 3
SELECT x.* FROM xdocs d, XMLTABLE('/catalog/book' PASSING d.body COLUMNS id int PATH '@id', title text) x
WHERE d.id = $1::int ORDER BY x.id;

--@ binary
SELECT id, body, CASE WHEN body IS DOCUMENT THEN xpath('/catalog/book/@id', body) END, body IS DOCUMENT FROM xdocs WHERE id IN (1, 2, 101, 202, 210) ORDER BY id;

--@ binary
SELECT xmlelement(name x, 'é'), xmlparse(content 'a<b/>'), xmlcomment('c'), XMLSERIALIZE(DOCUMENT '<a/>' AS text);

--@ binary
--@ bind '<p><q>é</q></p>'
SELECT $1::xml, (xpath('//q/text()', $1::xml))[1];

-- xml has no equality: grouping and DISTINCT need a cast.
--@ error 42883
SELECT DISTINCT body FROM xdocs;

--@ error 42883
SELECT count(*) FROM xdocs a JOIN xdocs b ON a.body = b.body;

SELECT body::text, count(*) FROM xdocs WHERE kind = 'odd' GROUP BY body::text ORDER BY 1;
