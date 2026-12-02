-- The text-handling contrib modules: citext, pg_trgm, unaccent,
-- fuzzystrmatch, dict_int and dict_xsyn.  Each is installed (some at an old
-- version and then updated), its member objects are counted, and its types,
-- operators, functions, dictionaries and operator classes are used on a few
-- hundred stored words: read in text and binary, bound as parameters, copied
-- out and in, indexed, changed in place, and fed bad input.

CREATE VIEW ext_members AS
SELECT e.extname, (pg_identify_object(d.classid, d.objid, d.objsubid)).type AS kind,
       pg_describe_object(d.classid, d.objid, d.objsubid) AS member
FROM pg_depend d JOIN pg_extension e ON d.refclassid = 'pg_extension'::regclass AND d.refobjid = e.oid
WHERE d.deptype = 'e';

SELECT name, version, installed, superuser, trusted, relocatable, schema, requires
FROM pg_available_extension_versions
WHERE name IN ('citext', 'pg_trgm', 'unaccent', 'fuzzystrmatch', 'dict_int', 'dict_xsyn')
ORDER BY name, version;

SELECT * FROM pg_extension_update_paths('citext') WHERE path IS NOT NULL ORDER BY source, target;

-- Old versions first, then updated in place.
CREATE EXTENSION citext VERSION '1.4';
CREATE EXTENSION pg_trgm VERSION '1.3';
CREATE EXTENSION fuzzystrmatch VERSION '1.1';

SELECT extname, kind, count(*) FROM ext_members GROUP BY 1, 2 ORDER BY 1, 2;

SELECT p.oid::regprocedure, p.proparallel, p.provolatile, p.proisstrict
FROM pg_proc p JOIN pg_depend d ON d.classid = 'pg_proc'::regclass AND d.objid = p.oid AND d.deptype = 'e'
WHERE d.refobjid = (SELECT oid FROM pg_extension WHERE extname = 'pg_trgm')
ORDER BY p.oid::regprocedure::text;

ALTER EXTENSION citext UPDATE TO '1.6';
SELECT extname, extversion FROM pg_extension WHERE extname = 'citext';
ALTER EXTENSION citext UPDATE;
ALTER EXTENSION pg_trgm UPDATE;
ALTER EXTENSION fuzzystrmatch UPDATE;

--@ error 22023
ALTER EXTENSION citext UPDATE TO '9.9';

--@ error 42710
CREATE EXTENSION citext;

CREATE EXTENSION IF NOT EXISTS citext;
CREATE EXTENSION unaccent;
CREATE EXTENSION dict_int;
CREATE EXTENSION dict_xsyn;

--@ error 0A000
CREATE EXTENSION no_such_module;

SELECT extname, extowner::regrole, extnamespace::regnamespace, extrelocatable, extversion, extconfig, extcondition
FROM pg_extension ORDER BY extname;

SELECT extname, kind, count(*) FROM ext_members GROUP BY 1, 2 ORDER BY 1, 2;

SELECT extname, member FROM ext_members
WHERE extname IN ('unaccent', 'dict_int', 'dict_xsyn', 'fuzzystrmatch') OR kind IN ('cast', 'operator class', 'type')
ORDER BY extname, member;

SELECT p.oid::regprocedure, p.proparallel, p.provolatile, p.proisstrict
FROM pg_proc p JOIN pg_depend d ON d.classid = 'pg_proc'::regclass AND d.objid = p.oid AND d.deptype = 'e'
WHERE d.refobjid IN (SELECT oid FROM pg_extension WHERE extname IN ('pg_trgm', 'fuzzystrmatch'))
ORDER BY p.oid::regprocedure::text;

-- The words: three hundred computed rows and the boundary cases.
CREATE TABLE words (
    id   int PRIMARY KEY,
    w    citext,
    wi   citext COLLATE "und-x-icu",
    t    text,
    tag  citext[],
    note varchar(40)
);

INSERT INTO words
SELECT g,
       v,
       v,
       lower(v::text) || CASE WHEN g % 5 = 0 THEN ' and more' ELSE '' END,
       ARRAY[('Tag' || g % 4)::citext, ('TAG' || g % 6)::citext],
       'note ' || g
FROM generate_series(1, 300) g,
     LATERAL (SELECT (CASE g % 4 WHEN 0 THEN upper(b) WHEN 1 THEN lower(b) ELSE b END
                      || CASE g % 3 WHEN 0 THEN '' WHEN 1 THEN ' ' || g ELSE '-' || g % 7 END)::citext AS v
              FROM (SELECT (ARRAY['apple', 'Apple pie', 'banana', 'Bananas', 'cherry', 'Straße', 'STRASSE',
                                  'école', 'ÉCOLE', 'naïve', 'Hôtel', 'café', 'Ωμέγα', 'ωμέγα', '日本語',
                                  'Müller', 'Mueller', 'Schmidt', 'Smith', 'Smyth', 'Thompson', 'Tomson',
                                  'supernova', 'Ashcraft', 'Tymczak', 'Pfister', 'Jackson', 'Washington',
                                  'Lee', 'Gutierrez', 'Rubin', 'Rupert', 'Knight', 'Phone', 'Xavier',
                                  'Zhōu', 'Ærøskøbing', 'Łódź', 'Ångström', 'crème brûlée', 'piñata'])[1 + g % 41] AS b) s) s;

INSERT INTO words VALUES
(1001, NULL, NULL, NULL, NULL, NULL),
(1002, '', '', '', '{}', ''),
(1003, repeat('Ab', 2000), repeat('Ab', 2000), repeat('ab', 2000), '{x}', 'long'),
(1004, '😀 Emoji Ωμέγα Straße ǅ', '😀 Emoji Ωμέγα Straße ǅ', '😀 emoji ωμέγα straße ǆ', '{😀,Ωμέγα}', 'multibyte'),
(1005, '   ', '   ', '   ', '{" "}', 'blanks'),
(1006, '!!!', '!!!', '!!!', '{"!"}', 'punctuation'),
(1007, 'a', 'A', 'a', '{A,a}', 'single'),
(1008, 'tab	and
newline', 'TAB	AND
NEWLINE', 'tab	and
newline', '{"a,b","q\"t",NULL}', 'control');

SELECT id, w, wi, t, tag, note FROM words WHERE id % 13 = 0 OR id > 1000 ORDER BY id;

--@ binary
SELECT id, w, wi, tag FROM words WHERE id % 29 = 0 OR id > 1001 ORDER BY id;

-- citext: comparisons fold case through lower() under the column's collation.
SELECT id, w, w = 'APPLE', w = 'apple'::text, w <> 'Apple', w < 'b', w >= 'STRASSE', wi = 'ÉCOLE', w = 'ÉCOLE',
       citext_cmp(w, 'Cherry'), citext_eq(w, 'CHERRY'), citext_hash(w), citext_hash_extended(w, 42)
FROM words WHERE id BETWEEN 1 AND 15 OR id > 1001 ORDER BY id;

SELECT w, count(*), min(id), max(id) FROM words GROUP BY w HAVING count(*) > 1 ORDER BY w, 2;

SELECT wi, count(*) FROM words WHERE id < 90 GROUP BY wi HAVING count(*) > 1 ORDER BY wi;

SELECT count(DISTINCT w), count(DISTINCT wi), count(DISTINCT t), count(DISTINCT w::text) FROM words;

SELECT min(w), max(w), min(wi), max(wi), min(t), max(t) FROM words;

SELECT w FROM words WHERE id < 50 ORDER BY w, id;

SELECT wi FROM words WHERE id < 50 ORDER BY wi DESC, id;

SELECT DISTINCT w FROM words WHERE w ILIKE '%strasse%' OR w LIKE 'straße%' ORDER BY w;

-- The pattern operators and the text-search-like functions, against citext and text.
SELECT id, w, w ~<~ 'cherry', w ~<=~ 'CHERRY', w ~>~ 'Cherry', w ~>=~ 'cherry', citext_pattern_cmp(w, 'CHERRY'),
       citext_pattern_lt(w, 'm'), citext_pattern_le(w, 'M'), citext_pattern_gt(w, 'M'), citext_pattern_ge(w, 'm')
FROM words WHERE id BETWEEN 1 AND 12 ORDER BY id;

SELECT id, w FROM words WHERE w LIKE 'APPLE%' ORDER BY id LIMIT 8;
SELECT id, w FROM words WHERE w ~~ 'banana%'::text ORDER BY id LIMIT 8;
SELECT id, w FROM words WHERE w ~~* 'SMI%' ORDER BY id;
SELECT id, w FROM words WHERE w !~~ '%a%' AND w !~~* '%E%' AND id < 300 ORDER BY id;
SELECT id, w FROM words WHERE w ~ '^sm[iy]th' ORDER BY id;
SELECT id, w FROM words WHERE w ~* '^TH?OMP?SON-' ORDER BY id;
SELECT id, w FROM words WHERE w !~ '[a-z]' AND id < 300 ORDER BY id;
SELECT id, w FROM words WHERE w !~* '[aeiou]' AND id < 300 ORDER BY id;
SELECT id, w FROM words WHERE w ~ 'X'::citext AND w !~ 'q'::citext ORDER BY id;
SELECT id, w FROM words WHERE w ~~ 'pFIST%'::citext AND w !~~ '%-%'::citext ORDER BY id;
SELECT id, w FROM words WHERE w ~~* 'jack%'::citext AND w !~~* '%3%'::citext AND w !~* '9'::citext ORDER BY id;
SELECT texticlike(w, 'APP%'), texticnlike(w, 'app%'), texticregexeq(w, '^A'), texticregexne(w, '^a'),
       texticlike(w, 'APP%'::citext), texticnlike(w, 'app%'::citext), texticregexeq(w, '^A'::citext), texticregexne(w, '^a'::citext)
FROM words WHERE id IN (1, 2, 41, 1002) ORDER BY id;

SELECT id, w, regexp_match(w, 'P(.)'), regexp_match(w, 'P(.)', 'c'), regexp_replace(w, 'A', '*'),
       regexp_replace(w, 'A', '*', 'g'), regexp_replace(w, 'A', '*', 'gc'), regexp_split_to_array(w, 'E'),
       regexp_split_to_array(w, 'E', 'c'), replace(w, 'P', '#'), split_part(w, 'E', 2), strpos(w, 'E'),
       translate(w, 'AEIOU', '12345')
FROM words WHERE id BETWEEN 1 AND 10 OR id IN (1003, 1004) ORDER BY id;

SELECT id, m FROM words, regexp_matches(w, '[AEIOU]', 'g') WITH ORDINALITY x(m, n) WHERE id IN (2, 3, 4) ORDER BY id, n;
SELECT id, m FROM words, regexp_matches(w, '[A]') m WHERE id IN (5, 6) ORDER BY id;
SELECT id, part, n FROM words, regexp_split_to_table(w, 'A') WITH ORDINALITY x(part, n) WHERE id IN (1, 26) ORDER BY id, n;
SELECT id, part FROM words, regexp_split_to_table(w, 'A', 'c') part WHERE id = 26 ORDER BY 2;

--@ error 2201B
SELECT regexp_match(w, '(') FROM words WHERE id = 1;

--@ error 22023
SELECT regexp_replace(w, 'a', 'b', 'z') FROM words WHERE id = 1;

SELECT split_part(w, 'e', 0) FROM words WHERE id = 1;

-- Casts in and out of citext.
SELECT true::citext, false::citext, inet '10.1.2.3/24'::citext, 'Abc '::char(5)::citext || '|', citext(true),
       citext('x'::char(3)), citext('::1'::inet), 'Text'::text::citext = 'TEXT', 'vC'::varchar::citext = 'VC'::citext,
       'abc'::citext::char(2), 'abc'::citext::varchar(1), w::text, w::varchar(5), w::char(3), w::bpchar
FROM words WHERE id IN (2, 1004) ORDER BY id;

SELECT count(*) FILTER (WHERE w::text::citext = w), count(*) FILTER (WHERE w::varchar::citext = w),
       count(*) FILTER (WHERE upper(w::text)::citext = w), count(*) FILTER (WHERE lower(w) = lower(t))
FROM words;

SELECT castsource::regtype, casttarget::regtype, castfunc::regprocedure, castcontext, castmethod
FROM pg_cast WHERE castsource = 'citext'::regtype OR casttarget = 'citext'::regtype ORDER BY 1::text, 2::text;

--@ error 22001
INSERT INTO words (id, note) VALUES (5000, repeat('x', 41)::citext);

--@ error 22021
SELECT convert_from('\xc3'::bytea, 'UTF8')::citext;

--@ error 22P02
SELECT 'abc'::citext::int;

SELECT 1::citext, 2.5::citext, now()::date::citext IS NOT NULL;

--@ error 42883
SELECT 'a'::citext + 'b'::citext;

--@ error 42P21
SELECT 'a'::citext || 'b' = 'A' COLLATE "C" || 'B' COLLATE "POSIX";

-- Parameters.
--@ bind 2001 'BOUND Word' 'ÉCOLE bound' 'bound text' '{A,b,"C d"}'
INSERT INTO words (id, w, wi, t, tag) VALUES ($1, $2, $3, $4, $5) RETURNING *;

--@ bind 'bound WORD' 'école BOUND'
SELECT id, w, wi FROM words WHERE w = $1 OR wi = $2 ORDER BY id;

--@ binary
--@ bind 'apple%' 'TAG1'
SELECT id, w, tag FROM words WHERE w LIKE $1 AND $2::citext = ANY (tag) ORDER BY id;

--@ binary
--@ bind 'MiXeD' 'ünï'
SELECT $1::citext, $2::citext, $1::citext = 'mixed', $2::citext < 'Z';

-- Arrays of citext.
SELECT id, tag, 'tag2' = ANY (tag), tag @> '{TAG3}', array_position(tag, 'tag0'::citext), array_agg(x ORDER BY x)
FROM words, unnest(tag) x WHERE id BETWEEN 1 AND 8 OR id > 1001 GROUP BY id, tag ORDER BY id;

SELECT tag, count(*) FROM words GROUP BY tag ORDER BY tag NULLS FIRST LIMIT 12;

-- COPY out and back in, in each format, compared with EXCEPT both ways.
COPY (SELECT id, w, wi, tag FROM words WHERE id % 37 = 0 OR id > 1000 ORDER BY id) TO STDOUT;
COPY (SELECT id, w, tag FROM words WHERE id % 50 = 0 OR id > 1000 ORDER BY id) TO STDOUT (FORMAT csv, HEADER, FORCE_QUOTE *);
COPY (SELECT id, w, wi FROM words WHERE id IN (1, 1002, 1004)) TO STDOUT (FORMAT binary);

CREATE TABLE words_copy (LIKE words INCLUDING ALL);
CREATE VIEW words_diff AS
    (SELECT 'missing' AS side, id, w::text AS w, wi::text AS wi, t, tag::text[] AS tag, note FROM words
     EXCEPT SELECT 'missing', id, w::text, wi::text, t, tag::text[], note FROM words_copy)
    UNION ALL
    (SELECT 'extra', id, w::text, wi::text, t, tag::text[], note FROM words_copy
     EXCEPT SELECT 'extra', id, w::text, wi::text, t, tag::text[], note FROM words);

COPY words TO '@RUN@/words.txt';
COPY words_copy FROM '@RUN@/words.txt';
SELECT side, id FROM words_diff ORDER BY side, id;
TRUNCATE words_copy;
COPY words TO '@RUN@/words.csv' (FORMAT csv, HEADER, NULL 'NULL');
COPY words_copy FROM '@RUN@/words.csv' (FORMAT csv, HEADER, NULL 'NULL');
SELECT side, id FROM words_diff ORDER BY side, id;
TRUNCATE words_copy;
COPY words TO '@RUN@/words.bin' (FORMAT binary);
COPY words_copy FROM '@RUN@/words.bin' (FORMAT binary);
SELECT side, id FROM words_diff ORDER BY side, id;
SELECT count(*), sum(length(w)), sum(octet_length(wi)) FROM words_copy;

--@ error 23505
COPY words_copy (id, w) FROM STDIN;
3001	Fresh
3001	FRESH
\.

-- citext indexes: btree and hash citext_ops, btree citext_pattern_ops, a
-- unique index that folds case.
CREATE INDEX words_w_btree ON words (w);
CREATE INDEX words_w_hash ON words USING hash (w);
CREATE INDEX words_w_pattern ON words (w citext_pattern_ops);
CREATE UNIQUE INDEX words_note_ci ON words ((note::citext));

--@ error 23505
INSERT INTO words (id, note) VALUES (5001, 'NOTE 7');

--@ error 42704
CREATE INDEX words_w_gin ON words USING gin (w);

ANALYZE words;

SET enable_seqscan = off;
SET enable_bitmapscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM words WHERE w = 'SMITH';
SELECT id, w FROM words WHERE w = 'SMITH' ORDER BY id;
SET enable_indexscan = off;
SET enable_bitmapscan = on;
EXPLAIN (COSTS OFF) SELECT id FROM words WHERE w = 'SMITH';
SELECT id, w FROM words WHERE w = 'SMITH' ORDER BY id;
RESET enable_indexscan;
SET enable_bitmapscan = off;
EXPLAIN (COSTS OFF) SELECT id, w FROM words WHERE w ~>=~ 'TH' AND w ~<~ 'TI' ORDER BY w ~<~ 'x', id;
SELECT id, w FROM words WHERE w ~>=~ 'TH' AND w ~<~ 'TI' ORDER BY id;
EXPLAIN (COSTS OFF) SELECT w FROM words WHERE w > 'X' ORDER BY w LIMIT 5;
SELECT w, id FROM words WHERE w > 'X' ORDER BY w, id LIMIT 8;
SELECT id FROM words WHERE note::citext = 'NOTE 77';
EXPLAIN (COSTS OFF) SELECT id FROM words WHERE note::citext = 'NOTE 77';
RESET enable_bitmapscan;
RESET enable_seqscan;

(SELECT id FROM words WHERE w IN ('apple', 'STRASSE', 'école'))
EXCEPT
(SELECT id FROM words WHERE lower(w::text) IN ('apple', 'strasse', 'école'));

-- pg_trgm: trigrams, similarities, thresholds.
SET pg_trgm.similarity_threshold = 0.3;
SET pg_trgm.word_similarity_threshold = 0.6;
SET pg_trgm.strict_word_similarity_threshold = 0.5;
SELECT set_limit(0.3), show_limit(), current_setting('pg_trgm.similarity_threshold');

SELECT id, t, show_trgm(t) FROM words WHERE id IN (1, 2, 6, 13, 15, 1002, 1004, 1005, 1006, 1007) ORDER BY id;

SELECT id, t, similarity(t, 'apple pie'), word_similarity('apple', t), strict_word_similarity('apple', t),
       t % 'apple pie', 'apple' <% t, t %> 'apple', 'apple' <<% t, t %>> 'apple',
       t <-> 'apple pie', 'apple' <<-> t, t <->> 'apple', 'apple' <<<-> t, t <->>> 'apple'
FROM words WHERE id BETWEEN 1 AND 6 OR id IN (41, 42, 1002, 1004, 1006) ORDER BY id;

SELECT similarity_op(t, 'smith'), word_similarity_op('smith', t), word_similarity_commutator_op(t, 'smith'),
       strict_word_similarity_op('smith', t), strict_word_similarity_commutator_op(t, 'smith'),
       similarity_dist(t, 'smith'), word_similarity_dist_op('smith', t), word_similarity_dist_commutator_op(t, 'smith'),
       strict_word_similarity_dist_op('smith', t), strict_word_similarity_dist_commutator_op(t, 'smith')
FROM words WHERE id IN (18, 19, 59) ORDER BY id;

SELECT id, t FROM words WHERE t % 'smyth' ORDER BY similarity(t, 'smyth') DESC, id;
SELECT id, t FROM words WHERE 'washington' <% t ORDER BY id;
SELECT id, t FROM words WHERE 'thomson' <<% t ORDER BY id;

SET pg_trgm.similarity_threshold = 0.6;
SELECT show_limit(), count(*) FILTER (WHERE t % 'smyth') FROM words;
SELECT set_limit(0.3);

--@ error 22023
SET pg_trgm.similarity_threshold = 1.5;

--@ error 22023
SELECT set_limit(-0.1);

--@ error 0A000
SELECT 'abc'::gtrgm;

SELECT round(avg(similarity(t, 'banana'))::numeric, 4), max(similarity(t, 'café')), count(DISTINCT show_trgm(t)) FROM words;

-- pg_trgm indexes: GIN first, then GiST with each signature length.
SET max_parallel_maintenance_workers = 0;
CREATE INDEX words_t_gin ON words USING gin (t gin_trgm_ops);
ANALYZE words;

CREATE TABLE trgm_answers (q text, id int);

SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM words WHERE t % 'smyth';
EXPLAIN (COSTS OFF) SELECT id FROM words WHERE t LIKE '%ashing%';
EXPLAIN (COSTS OFF) SELECT id FROM words WHERE t ~ '^(sm|tom)';
INSERT INTO trgm_answers SELECT 'sim', id FROM words WHERE t % 'smyth' ORDER BY id;
INSERT INTO trgm_answers SELECT 'word', id FROM words WHERE 'washington' <% t ORDER BY id;
INSERT INTO trgm_answers SELECT 'strict', id FROM words WHERE 'thomson' <<% t ORDER BY id;
INSERT INTO trgm_answers SELECT 'like', id FROM words WHERE t LIKE '%ashing%' ORDER BY id;
INSERT INTO trgm_answers SELECT 'ilike', id FROM words WHERE t ILIKE '%STRA%E%' ORDER BY id;
INSERT INTO trgm_answers SELECT 'regex', id FROM words WHERE t ~ '^(sm|tom)' ORDER BY id;
INSERT INTO trgm_answers SELECT 'iregex', id FROM words WHERE t ~* 'MÜ|ÓDŹ' ORDER BY id;
INSERT INTO trgm_answers SELECT 'eq', id FROM words WHERE t = 'rubin 30' ORDER BY id;
INSERT INTO trgm_answers SELECT 'short', id FROM words WHERE t LIKE '%a%' ORDER BY id;
SELECT q, array_agg(id ORDER BY id) FROM trgm_answers GROUP BY q ORDER BY q;
RESET enable_seqscan;

-- The same queries by sequential scan give the same answers.
SET enable_indexscan = off;
SET enable_bitmapscan = off;
CREATE VIEW trgm_seq AS
          SELECT 'sim' AS q, id FROM words WHERE t % 'smyth'
UNION ALL SELECT 'word', id FROM words WHERE 'washington' <% t
UNION ALL SELECT 'strict', id FROM words WHERE 'thomson' <<% t
UNION ALL SELECT 'like', id FROM words WHERE t LIKE '%ashing%'
UNION ALL SELECT 'ilike', id FROM words WHERE t ILIKE '%STRA%E%'
UNION ALL SELECT 'regex', id FROM words WHERE t ~ '^(sm|tom)'
UNION ALL SELECT 'iregex', id FROM words WHERE t ~* 'MÜ|ÓDŹ'
UNION ALL SELECT 'eq', id FROM words WHERE t = 'rubin 30'
UNION ALL SELECT 'short', id FROM words WHERE t LIKE '%a%';
(SELECT * FROM trgm_seq EXCEPT SELECT * FROM trgm_answers) UNION ALL (SELECT * FROM trgm_answers EXCEPT SELECT * FROM trgm_seq);
SELECT count(*) FROM trgm_seq;
RESET enable_indexscan;
RESET enable_bitmapscan;

--@ error 2201B
SELECT id FROM words WHERE t ~ '(';

DROP INDEX words_t_gin;
CREATE INDEX words_t_gist ON words USING gist (t gist_trgm_ops(siglen = 32));

--@ error 22023
CREATE INDEX words_t_bad ON words USING gist (t gist_trgm_ops(siglen = 0));

--@ error 22023
CREATE INDEX words_t_bad ON words USING gist (t gist_trgm_ops(siglen = 3000));

--@ error 22023
CREATE INDEX words_t_bad ON words USING gist (t gist_trgm_ops(sigsize = 12));

SELECT indexrelid::regclass, indclass::regclass[]::text, pg_get_indexdef(indexrelid)
FROM pg_index WHERE indrelid = 'words'::regclass ORDER BY 1::text;

SET enable_seqscan = off;
SET enable_bitmapscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM words WHERE t % 'smyth';
EXPLAIN (COSTS OFF) SELECT id, t <-> 'smith' FROM words ORDER BY t <-> 'smith', id LIMIT 10;
SELECT id, t, round((t <-> 'smith')::numeric, 5) FROM words ORDER BY t <-> 'smith', id LIMIT 10;
SELECT id, t, round(('wash' <<-> t)::numeric, 5) FROM words ORDER BY 'wash' <<-> t, id LIMIT 8;
SELECT id, t, round(('tomson' <<<-> t)::numeric, 5) FROM words ORDER BY 'tomson' <<<-> t, id LIMIT 8;
SELECT id, t, round((t <->> 'apple')::numeric, 5) FROM words ORDER BY t <->> 'apple', id LIMIT 6;
SELECT id, t, round((t <->>> 'lee')::numeric, 5) FROM words ORDER BY t <->>> 'lee', id LIMIT 6;
TRUNCATE trgm_answers;
INSERT INTO trgm_answers SELECT 'sim', id FROM words WHERE t % 'smyth' ORDER BY id;
INSERT INTO trgm_answers SELECT 'word', id FROM words WHERE 'washington' <% t ORDER BY id;
INSERT INTO trgm_answers SELECT 'strict', id FROM words WHERE 'thomson' <<% t ORDER BY id;
INSERT INTO trgm_answers SELECT 'like', id FROM words WHERE t LIKE '%ashing%' ORDER BY id;
INSERT INTO trgm_answers SELECT 'ilike', id FROM words WHERE t ILIKE '%STRA%E%' ORDER BY id;
INSERT INTO trgm_answers SELECT 'regex', id FROM words WHERE t ~ '^(sm|tom)' ORDER BY id;
INSERT INTO trgm_answers SELECT 'iregex', id FROM words WHERE t ~* 'MÜ|ÓDŹ' ORDER BY id;
INSERT INTO trgm_answers SELECT 'eq', id FROM words WHERE t = 'rubin 30' ORDER BY id;
INSERT INTO trgm_answers SELECT 'short', id FROM words WHERE t LIKE '%a%' ORDER BY id;
SET enable_indexscan = off;
(SELECT * FROM trgm_seq EXCEPT SELECT * FROM trgm_answers) UNION ALL (SELECT * FROM trgm_answers EXCEPT SELECT * FROM trgm_seq);
RESET enable_indexscan;

-- Change words in place; both index kinds follow.
UPDATE words SET t = t || ' smithy', w = upper(w::text), wi = lower(wi::text) WHERE id % 10 = 7 AND id < 300;
SELECT id, w, wi, t FROM words WHERE id % 10 = 7 AND id < 60 ORDER BY id;
SELECT id, t, round((t <-> 'smith')::numeric, 5) FROM words ORDER BY t <-> 'smith', id LIMIT 10;
SELECT id FROM words WHERE 'smithy' <% t ORDER BY id;
SELECT id, w FROM words WHERE w = 'smith' ORDER BY id;
RESET enable_bitmapscan;
RESET enable_seqscan;
SELECT count(*) FROM words WHERE 'smithy' <% t;

CREATE INDEX words_t_gin ON words USING gin (t gin_trgm_ops);
SET enable_seqscan = off;
SET enable_indexscan = off;
SELECT id FROM words WHERE t LIKE '%mithy%' ORDER BY id;
RESET enable_indexscan;
RESET enable_seqscan;

-- unaccent: the function, the dictionary, and a configuration built on it.
SELECT id, w, unaccent(w::text), unaccent('unaccent', t), unaccent('public.unaccent'::regdictionary, t)
FROM words WHERE id IN (6, 8, 9, 10, 11, 12, 16, 37, 38, 39, 40, 41, 1004) ORDER BY id;

SELECT unaccent('Ærøskøbing Œuvre ﬁnancé ½ №5 ℃ Ⅻ “quoted” ‘single’ … ŀ'), unaccent(''), unaccent(NULL),
       ts_lexize('unaccent', 'Hôtel'), ts_lexize('unaccent', 'hotel'), ts_lexize('unaccent', 'Straße');

SELECT count(*) FILTER (WHERE unaccent(t) <> t), count(DISTINCT unaccent(t)) FROM words;

CREATE TEXT SEARCH CONFIGURATION fr_unaccent (COPY = simple);
ALTER TEXT SEARCH CONFIGURATION fr_unaccent ALTER MAPPING FOR hword, hword_part, word WITH unaccent, simple;
SELECT id, to_tsvector('fr_unaccent', t) FROM words WHERE id IN (8, 9, 10, 11, 12, 37, 1004) ORDER BY id;
SELECT id, t FROM words WHERE to_tsvector('fr_unaccent', t) @@ to_tsquery('fr_unaccent', 'Ecole & Hotel | creme') ORDER BY id;
SELECT * FROM ts_debug('fr_unaccent', 'Crème brûlée à l''hôtel') ORDER BY 1, 2, 3;

CREATE TEXT SEARCH DICTIONARY unaccent2 (TEMPLATE = unaccent, RULES = 'unaccent');
SELECT ts_lexize('unaccent2', 'naïve'), unaccent('unaccent2', 'Ångström');

--@ error 22023
CREATE TEXT SEARCH DICTIONARY unaccent3 (TEMPLATE = unaccent, FILE = 'unaccent');

--@ error 22023
CREATE TEXT SEARCH DICTIONARY unaccent3 (TEMPLATE = unaccent);

--@ error 22023
CREATE TEXT SEARCH DICTIONARY unaccent3 (TEMPLATE = unaccent, RULES = 'unaccent', RULES = 'unaccent');

--@ error 42P17
CREATE INDEX words_unaccent ON words (unaccent(t));

--@ error 42704
SELECT unaccent('no_such_dictionary', 'x');

-- fuzzystrmatch.
SELECT id, t, soundex(t), text_soundex(t), difference(t, 'smith'), metaphone(t, 8), dmetaphone(t), dmetaphone_alt(t),
       daitch_mokotoff(t), levenshtein(t, 'smith'), levenshtein(t, 'smith', 2, 3, 4),
       levenshtein_less_equal(t, 'smith', 3), levenshtein_less_equal(t, 'smith', 1, 5, 1, 4)
FROM words WHERE id BETWEEN 15 AND 35 OR id IN (6, 7, 10, 13, 15, 36, 37, 38, 1002, 1004, 1005, 1006, 1007, 1008) ORDER BY id;

SELECT soundex(t), count(*), min(t) FROM words WHERE id < 300 GROUP BY 1 ORDER BY 2 DESC, 1 LIMIT 12;
SELECT dmetaphone(t), dmetaphone_alt(t), count(*) FROM words WHERE id < 300 GROUP BY 1, 2 ORDER BY 3 DESC, 1, 2 LIMIT 12;
SELECT daitch_mokotoff(x), x FROM unnest(ARRAY['Peters', 'Peterson', 'Moskowitz', 'Moskovitz', 'Auerbach', 'Uhrbach',
                                                 'Jackson', 'Jackson-Jackson', 'Kleinman', 'Lowy', 'Levy', 'Szlachter',
                                                 'Tchebychev', 'Österreich', 'Łódź', '', '1234', 'Ñ']) x ORDER BY x;
SELECT metaphone('Thompson', 2), metaphone('Knight', 255), metaphone('', 4), soundex(''), difference('', ''),
       levenshtein('', ''), levenshtein('kitten', 'sitting'), levenshtein('ωμέγα', 'Ωμέγα'),
       levenshtein_less_equal('kitten', 'sitting', 1), dmetaphone(''), dmetaphone('Ωμέγα'), soundex('Ωμέγα');

SELECT id, t FROM words WHERE soundex(t) = soundex('Smith') AND id < 300 ORDER BY id;
SELECT id, t FROM words WHERE id <> 1003 AND levenshtein_less_equal(t, 'tomson', 2) <= 2 ORDER BY id;

--@ error 22023
SELECT levenshtein(t, 'x') FROM words WHERE id = 1003;

--@ error 22023
SELECT metaphone(t, 4) FROM words WHERE id = 1003;

--@ error 22023
SELECT metaphone('abc', 300);

--@ error 2200F
SELECT metaphone('abc', 0);

--@ error 42883
SELECT soundex(42);

-- dict_int.
SELECT ts_lexize('intdict', '12345678'), ts_lexize('intdict', '-12345678'), ts_lexize('intdict', '123'),
       ts_lexize('intdict', '+42'), ts_lexize('intdict', 'abc'), ts_lexize('intdict', '');
ALTER TEXT SEARCH DICTIONARY intdict (MAXLEN = 4, REJECTLONG = true);
SELECT ts_lexize('intdict', '12345678'), ts_lexize('intdict', '1234'), ts_lexize('intdict', '-123');
ALTER TEXT SEARCH DICTIONARY intdict (MAXLEN = 3, REJECTLONG = false, ABSVAL = true);
SELECT ts_lexize('intdict', '-12345'), ts_lexize('intdict', '+987'), ts_lexize('intdict', '-1');
SELECT dictname, dictinitoption FROM pg_ts_dict WHERE dictname IN ('intdict', 'xsyn', 'unaccent', 'unaccent2') ORDER BY 1;

--@ error 22023
ALTER TEXT SEARCH DICTIONARY intdict (MAXLEN = 0);

--@ error 22023
ALTER TEXT SEARCH DICTIONARY intdict (MAXLENGTH = 3);

--@ error 42601
ALTER TEXT SEARCH DICTIONARY intdict (REJECTLONG = maybe);

CREATE TEXT SEARCH CONFIGURATION numbers (COPY = simple);
ALTER TEXT SEARCH CONFIGURATION numbers ALTER MAPPING FOR int, uint WITH intdict;
SELECT id, to_tsvector('numbers', note) FROM words WHERE id IN (1, 77, 123, 299) ORDER BY id;
SELECT to_tsvector('numbers', 'order 123456 of -98765 items +12');

-- dict_xsyn with each option combination.
SELECT ts_lexize('xsyn', 'supernova'), ts_lexize('xsyn', 'sn'), ts_lexize('xsyn', 'nova');
ALTER TEXT SEARCH DICTIONARY xsyn (RULES = 'xsyn_sample', KEEPORIG = false, MATCHORIG = true, KEEPSYNONYMS = true, MATCHSYNONYMS = false);
SELECT ts_lexize('xsyn', 'supernova'), ts_lexize('xsyn', 'sne'), ts_lexize('xsyn', '1987a');
ALTER TEXT SEARCH DICTIONARY xsyn (RULES = 'xsyn_sample', KEEPORIG = true, MATCHORIG = false, KEEPSYNONYMS = false, MATCHSYNONYMS = true);
SELECT ts_lexize('xsyn', 'supernova'), ts_lexize('xsyn', 'sne'), ts_lexize('xsyn', '1987a');
ALTER TEXT SEARCH DICTIONARY xsyn (RULES = 'xsyn_sample', KEEPORIG = true, MATCHORIG = true, KEEPSYNONYMS = true, MATCHSYNONYMS = true);
SELECT ts_lexize('xsyn', 'supernova'), ts_lexize('xsyn', 'SN'), ts_lexize('xsyn', 'sn');

CREATE TEXT SEARCH CONFIGURATION astro (COPY = simple);
ALTER TEXT SEARCH CONFIGURATION astro ALTER MAPPING FOR asciiword WITH xsyn, simple;
SELECT id, t, to_tsvector('astro', t) FROM words WHERE t LIKE 'supernova%' ORDER BY id LIMIT 4;
SELECT count(*) FROM words WHERE to_tsvector('astro', t) @@ 'sn'::tsquery;

--@ error 22023
ALTER TEXT SEARCH DICTIONARY xsyn (KEEPORIG = true, COLOUR = 'red');

--@ error 42601
ALTER TEXT SEARCH DICTIONARY xsyn (MATCHORIG = 'often');

-- Moving relocatable extensions between schemas.
CREATE SCHEMA fz;
ALTER EXTENSION fuzzystrmatch SET SCHEMA fz;
--@ error 42883
SELECT soundex('Robert');
SELECT fz.soundex('Robert'), fz.levenshtein('a', 'b');
SELECT extname, extnamespace::regnamespace FROM pg_extension WHERE extname = 'fuzzystrmatch';
ALTER EXTENSION fuzzystrmatch SET SCHEMA public;
SELECT soundex('Robert');

CREATE SCHEMA ci;
ALTER EXTENSION citext SET SCHEMA ci;
SELECT format_type(atttypid, atttypmod), attname FROM pg_attribute WHERE attrelid = 'words'::regclass AND attnum > 0 ORDER BY attnum;
SELECT id, w FROM words WHERE w = 'SMITH' ORDER BY id;
SELECT 'x'::ci.citext = 'X';
ALTER EXTENSION citext SET SCHEMA public;

ALTER EXTENSION dict_int SET SCHEMA ci;
SELECT ts_lexize('ci.intdict', '-77'), extnamespace::regnamespace FROM pg_extension WHERE extname = 'dict_int';
--@ error 42704
SELECT ts_lexize('intdict', '1');
ALTER EXTENSION dict_int SET SCHEMA public;

--@ error 0A000
ALTER EXTENSION plpgsql SET SCHEMA ci;

-- Dropping: RESTRICT names the dependents, CASCADE removes them.
--@ error 2BP01
DROP EXTENSION citext;

--@ error 2BP01
DROP EXTENSION dict_xsyn RESTRICT;

--@ error 2BP01
DROP EXTENSION pg_trgm;

--@ error 2BP01
DROP EXTENSION unaccent;

CREATE TABLE ci_side (k citext PRIMARY KEY);
INSERT INTO ci_side VALUES ('One'), ('two');
--@ error 23505
INSERT INTO ci_side VALUES ('ONE');

DROP EXTENSION dict_xsyn CASCADE;
DROP EXTENSION dict_int CASCADE;

-- PostgreSQL 19.0 cannot drop pg_trgm by CASCADE from a session that has
-- not opened the GiST index with its options yet: the options function is
-- gone by the time the index is opened to be dropped.
--@ session fresh
--@ error 22023
DROP EXTENSION pg_trgm CASCADE;
--@ disconnect fresh
--@ session main

BEGIN;
DROP INDEX words_t_gist;
DROP EXTENSION pg_trgm CASCADE;
DROP EXTENSION citext CASCADE;
SELECT relname FROM pg_class WHERE relname LIKE 'words%' OR relname LIKE 'ci_side%' ORDER BY 1;
SELECT attname, format_type(atttypid, atttypmod) FROM pg_attribute
WHERE attrelid = 'words'::regclass AND attnum > 0 AND NOT attisdropped ORDER BY attnum;
SELECT extname FROM pg_extension ORDER BY 1;
--@ error 42883
SELECT similarity('a', 'b');
ROLLBACK;

DROP TABLE ci_side;
SELECT cfgname FROM pg_ts_config WHERE cfgnamespace = 'public'::regnamespace ORDER BY 1;
SELECT extname, kind, count(*) FROM ext_members GROUP BY 1, 2 ORDER BY 1, 2;

SELECT count(*), count(w), count(DISTINCT w), sum(length(t)) FROM words;

-- GiST pages depend on random tie-breaks during the build, and index sizes
-- are compared after the test: rebuild every GiST index last.
REINDEX INDEX words_t_gist;
