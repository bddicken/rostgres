-- Full text search: a small library of computed documents in several
-- languages, indexed, searched, ranked and highlighted. Along the way the
-- input syntax of tsvector and tsquery, the parser, the built-in and
-- file-based dictionaries, configurations and every text search function,
-- with malformed input as intended errors.

SHOW default_text_search_config;

-- The library: three hundred documents, a sixth of them in each language.
CREATE TABLE vocab (lang regconfig PRIMARY KEY, words text[] NOT NULL);

INSERT INTO vocab VALUES
('english', '{the,quick,brown,foxes,jumped,over,lazy,dogs,running,runs,databases,indexing,indexes,searched,searching,postgres,queries,ranking,stars,supernovae,booking,tickets,a,of,and,with,library,libraries,reader,reading,books,booked}'),
('french', '{le,chat,chats,mangeait,les,souris,rapidement,maison,maisons,bibliothèque,livres,lecture,été,où,très,et,une,lisait,étoiles,recherche}'),
('german', '{die,Katzen,Katze,fressen,Mäuse,schnell,Häuser,Bücher,lesen,über,Straße,und,der,Bibliothek,Sterne,suchen,gesucht,Leser}'),
('spanish', '{los,gatos,gato,comen,ratones,rápidamente,casas,libros,leyendo,biblioteca,niño,años,el,y,estrellas,buscar,búsqueda,lector}'),
('russian', '{кошки,кошка,едят,мышей,быстро,дома,книги,читают,библиотека,и,в,не,звёзды,поиск,искали,читатель}'),
('simple', '{alpha,beta,gamma,v2-beta,x86-64,9.6.24,3.14,-42,well-known,self-esteem,The,AND,or,café,naïve,über}');

CREATE TABLE docs (
    id    int PRIMARY KEY,
    lang  regconfig NOT NULL,
    title text NOT NULL,
    body  text NOT NULL,
    meta  jsonb,
    tsv   tsvector GENERATED ALWAYS AS (setweight(to_tsvector(lang, title), 'A')
                                        || setweight(to_tsvector(lang, body), 'D')) STORED
);

INSERT INTO docs (id, lang, title, body, meta)
SELECT g, v.lang,
       (SELECT string_agg(initcap(v.words[1 + (g * 7 + j * 3) % cardinality(v.words)]), ' ' ORDER BY j)
          FROM generate_series(1, 2 + g % 3) j),
       (SELECT string_agg(v.words[1 + (g * 11 + j * j * 5 + j) % cardinality(v.words)]
                          || CASE WHEN j % 9 = 0 THEN '. ' WHEN j % 5 = 0 THEN ', ' ELSE ' ' END, '' ORDER BY j)
          FROM generate_series(1, 6 + g % 17) j)
       || CASE WHEN g % 25 = 0 THEN ' See https://lib.example.org/doc/' || g || ' or mail desk' || g % 4 || '@lib.example.org.'
               WHEN g % 31 = 0 THEN ' <p>Tagged <b>' || v.words[1] || '</b> &amp; more</p>'
               ELSE '' END,
       jsonb_build_object('author', 'author' || g % 13, 'year', 2000 + g % 25,
                          'keywords', to_jsonb(v.words[1 + g % 5 : 3 + g % 5]),
                          'draft', g % 5 = 0, 'pages', g * 3 % 400,
                          'note', CASE WHEN g % 4 = 0 THEN NULL ELSE 'reading list ' || g END)
FROM generate_series(1, 300) g
JOIN (SELECT row_number() OVER (ORDER BY lang::text) - 1 AS k, lang, words FROM vocab) v ON v.k = g % 6;

-- Boundary documents: empty, only stop words, only punctuation, long text.
INSERT INTO docs (id, lang, title, body, meta) VALUES
(1001, 'english', '', '', NULL),
(1002, 'english', 'The And Of', 'a the of and with over', '{}'),
(1003, 'simple', '!!!', '... ,,, --- ???', '{"note": ""}'),
(1004, 'english', 'Supernovae stars',
 'Booking tickets for the supernovae: stars, stars and more stars! The booked readers were reading books in the library.',
 '{"author": "author1", "year": 2024, "keywords": ["stars"], "draft": false}'),
(1005, 'german', 'Straße der Bücher', 'Die Katzen lesen Bücher über die Straße und die Häuser.',
 '{"author": "author2", "year": 2020, "keywords": ["bücher"]}');

SELECT lang, count(*), min(id), max(id), sum(length(tsv)) FROM docs GROUP BY lang ORDER BY lang::text;

SELECT id, lang, title, body, tsv FROM docs WHERE id <= 12 OR id % 50 = 0 OR id > 1000 ORDER BY id;

--@ binary
SELECT id, lang, tsv, to_tsquery(lang, 'stars | sterne | étoiles') FROM docs WHERE id % 37 = 0 OR id > 1002 ORDER BY id;

-- tsvector input syntax: quoting, escapes, positions, weights, duplicates.
SELECT v, v::text::tsvector = v, length(v), strip(v)
FROM (VALUES ('a fat cat sat on a mat and ate a fat rat'::tsvector),
             ('  spaced   out   '),
             ('''quoted lexeme'':1 plain:2'),
             ('''it''''s'':3 ''a\''b'' back\\slash'),
             ('a\ b c\:d e\''f'),
             ('dup:3 dup:1 dup:2 dup:1'),
             ('w:1A,2B,3C,4D,5 w:6a'),
             ('z:16383 y:16384 x:99999'), ('''a''''b'':1A'),
             ('é:1 ü:2 日本:3 ''two words'':4C'),
             ('$%^&* ''(x)'' [y] {z}'),
             ('')) t(v)
ORDER BY v::text;

--@ error 42601
SELECT 'a:0'::tsvector;

--@ error 42601
SELECT 'a:1A,2X'::tsvector;

--@ error 42601
SELECT 'b:'::tsvector;

--@ error 42601
SELECT 'ok '''''''::tsvector;

--@ error 42601
SELECT 'c:1,'::tsvector;

--@ error 42601
SELECT 'd:x'::tsvector;

--@ error 42601
SELECT '''unterminated'::tsvector;

--@ error 42601
SELECT 'trailing\'::tsvector;

--@ error 54000
SELECT repeat('x', 2048)::tsvector;

--@ error 54000
SELECT (SELECT string_agg(repeat(chr(97 + g % 26), 2000) || g, ' ') FROM generate_series(1, 600) g)::tsvector;

-- More than 256 positions for one lexeme keep the first 256.
SELECT length(v), array_length(string_to_array(split_part(v::text, ':', 2), ','), 1), right(v::text, 12)
FROM (SELECT ('a:' || string_agg(g::text, ',') || ' b:7')::tsvector AS v FROM generate_series(1, 300) g) s;

-- tsquery input syntax: operators, precedence, phrase distances, prefixes, weights.
SELECT q, q::text::tsquery = q, numnode(q), querytree(q)
FROM (VALUES ('fat & rat'::tsquery), ('fat | rat & cat'), ('(fat | rat) & cat'), ('!fat & !rat'),
             ('!!fat'), ('!(fat | rat)'), ('fat <-> rat'), ('fat <2> rat'), ('fat <0> rat'),
             ('a <-> b <-> c'), ('a <-> (b | c)'), ('(a <-> b) & !c'), ('a <-> b & c <-> d | e'),
             ('a | b <-> c'), ('!a <-> b'), ('a <16384> b'),
             ('super:*'), ('super:*AB'), ('fat:A & rat:BC'), ('fat:a'), ('x:D*'),
             ('''quoted phrase'' & x'), ('''it''''s'''), ('a\&b | c\:d'), ('é & 日本'),
             ('  spaced  &   out '), ('!a'), ('a & !a')) t(q)
ORDER BY q::text;

--@ error 42601
SELECT 'fat & '::tsquery;

--@ error 42601
SELECT '& fat'::tsquery;

--@ error 42601
SELECT '(fat | rat'::tsquery;

--@ error 42601
SELECT 'fat | rat)'::tsquery;

--@ error 42601
SELECT 'fat rat'::tsquery;

--@ error 42601
SELECT 'a | | b'::tsquery;

--@ error 42601
SELECT '!'::tsquery;

--@ error 42601
SELECT 'a <x> b'::tsquery;

--@ error 42601
SELECT 'a <-1> b'::tsquery;

--@ error 22023
SELECT 'a <16385> b'::tsquery;

--@ error 42601
SELECT 'a:Z'::tsquery;

--@ error 54000
SELECT repeat('q', 2048)::tsquery;

-- An empty query is allowed, with a notice.
SELECT ''::tsquery, '   '::tsquery, numnode(''::tsquery);

-- Parsing text: every built-in configuration that matters.
SELECT cfg, to_tsvector(cfg, 'The quick brown foxes were jumping over the lazy dogs; libraries and indexes searched.')
FROM unnest('{simple,english,french,german,spanish,russian,italian,dutch,swedish,finnish,portuguese}'::regconfig[]) cfg
ORDER BY cfg::text;

SELECT to_tsvector('french', 'Les chats mangeaient les souris dans les maisons; l''été très chaud'),
       to_tsvector('german', 'Die Katzen fressen die Mäuse in der Straße; Häuser und Bücher'),
       to_tsvector('spanish', 'Los niños leyendo libros en la biblioteca durante muchos años'),
       to_tsvector('russian', 'Кошки быстро едят мышей, а читатели читают книги в библиотеке'),
       to_tsvector('italian', 'I gatti mangiano velocemente i topi nelle case'),
       to_tsvector('turkish', 'Kitapları okuyorlar ve kütüphaneye gidiyorlar');

SELECT to_tsvector('Default configuration from the setting'), to_tsquery('settings & defaults'),
       get_current_ts_config();

SET default_text_search_config = 'pg_catalog.german';
SELECT to_tsvector('Die Katzen lesen Bücher'), plainto_tsquery('Katzen und Bücher'), get_current_ts_config();

--@ error 22023
SET default_text_search_config = 'no_such_config';

--@ error 42704
SELECT to_tsvector('no_such_config', 'x');

RESET default_text_search_config;
SHOW default_text_search_config;

-- Long words, many positions.
SELECT to_tsvector('simple', 'short ' || repeat('y', 2100) || ' tail');

SELECT length(v), right(v::text, 30), v @@ 'end'::tsquery
FROM (SELECT to_tsvector('simple', repeat('w ', 17000) || 'end') AS v) s;

-- Queries from text, four ways.
SELECT f, cfg, q
FROM (VALUES ('english'::regconfig), ('simple'), ('french'), ('german')) c(cfg),
     LATERAL (VALUES ('to_tsquery', to_tsquery(cfg, 'Stars & (Booking | booked) & !the')),
                     ('plainto', plainto_tsquery(cfg, 'The stars of booking & tickets!')),
                     ('phraseto', phraseto_tsquery(cfg, 'the stars of the supernovae')),
                     ('websearch', websearch_to_tsquery(cfg, '"supernovae stars" -booking or tickets'))) t(f, q)
ORDER BY f, cfg::text;

SELECT to_tsquery('english', 'supernovae:* & star:AB'), to_tsquery('english', 'running <2> dogs'),
       to_tsquery('english', '''quick brown'' & fox'), to_tsquery('english', 'the <-> dogs'),
       to_tsquery('english', 'dogs <-> the <-> cats'), to_tsquery('english', '!the'),
       to_tsquery('simple', 'well-known & x86-64'), to_tsquery('english', 'well-known');

SELECT q, websearch_to_tsquery('english', q)
FROM (VALUES ('fat rat'), ('"fat rat" cat'), ('fat or rat'), ('fat OR -rat'), ('-fat'), ('"unclosed phrase'),
             ('or'), ('""'), ('fat -"rat cat"'), ('the dogs or the cats'), ('(fat & rat)'), ('a:* b:A'),
             ('"supernovae stars" "booking tickets"'), ('---fat'), ('fat or or rat'), ('')) t(q)
ORDER BY q;

SELECT phraseto_tsquery('english', 'the quick and the lazy'), phraseto_tsquery('english', 'of the of'),
       plainto_tsquery('english', 'the of and'), phraseto_tsquery('simple', 'a b a b');

--@ error 42601
SELECT to_tsquery('english', 'fat rat');

--@ error 42601
SELECT to_tsquery('english', 'fat & (rat');

-- The parser.
SELECT * FROM ts_token_type('default') ORDER BY tokid;

SELECT count(*) FROM ts_token_type(3722);

SELECT prsname, prsstart::text, prstoken::text, prsend::text, prsheadline::text, prslextype::text FROM pg_ts_parser;

SELECT p.tokid, t.alias, p.token
FROM ts_parse('default', 'Visit https://www.example.com:8080/docs/index.html?q=1#top or mail joe.bloggs@example.co.uk; '
              'host db-01.example.org, path /usr/local/bin/pg_ctl, file ../a/b.txt, 3.14 -42 +7 1e-10 2.5E+3 '
              'version 19.0.1 well-known self-esteem v2-beta x86-64 <b class="x">bold</b> &amp; &#169; '
              'café naïve-résumé 日本 ftp://ftp.x.org/pub www.foo.com/bar mailto:x@y.z') WITH ORDINALITY p(tokid, token, n)
JOIN ts_token_type('default') t ON t.tokid = p.tokid
ORDER BY p.n;

SELECT * FROM ts_parse(3722, '<!-- comment --> <?xml version="1.0"?> a&lt;b 0x1F 1,000 12:30 ..');

--@ error 42704
SELECT * FROM ts_parse('no_parser', 'x');

--@ error 42704
SELECT * FROM ts_token_type('no_parser');

SELECT alias, token, dictionaries, dictionary, lexemes
FROM ts_debug('english', 'The well-known v2-beta café x86-64 users@example.com <i>Stars</i> 12.5 and RUNNING dogs');

SELECT alias, token, lexemes FROM ts_debug('french', 'Les étoiles brillaient; https://ex.fr/été');

-- Dictionaries: the built-in ones.
SELECT d, w, ts_lexize(d, w)
FROM unnest('{simple,english_stem,french_stem,german_stem,spanish_stem,russian_stem}'::regdictionary[]) d,
     unnest('{The,running,Libraries,maisons,Bücher,niños,книги,stars,Über,und}'::text[]) w
ORDER BY d::text, w;

--@ error 42704
SELECT ts_lexize('no_such_dict', 'x');

-- Dictionaries from templates.
CREATE TEXT SEARCH DICTIONARY simple_stop (TEMPLATE = pg_catalog.simple, StopWords = english);
CREATE TEXT SEARCH DICTIONARY simple_pass (TEMPLATE = pg_catalog.simple, StopWords = english, Accept = false);
CREATE TEXT SEARCH DICTIONARY en_stem_fr_stop (TEMPLATE = snowball, Language = english, StopWords = french);

SELECT w, ts_lexize('simple_stop', w), ts_lexize('simple_pass', w), ts_lexize('en_stem_fr_stop', w)
FROM unnest('{The,Running,les,LIBRARIES,et}'::text[]) w ORDER BY w;

ALTER TEXT SEARCH DICTIONARY en_stem_fr_stop (StopWords = german);
SELECT ts_lexize('en_stem_fr_stop', 'les'), ts_lexize('en_stem_fr_stop', 'und'), ts_lexize('en_stem_fr_stop', 'readers');

SELECT dictname, dictinitoption FROM pg_ts_dict WHERE dictnamespace = 'public'::regnamespace ORDER BY dictname;

--@ error 22023
CREATE TEXT SEARCH DICTIONARY bad1 (TEMPLATE = snowball, StopWords = english);

--@ error 42704
CREATE TEXT SEARCH DICTIONARY bad2 (TEMPLATE = snowball, Language = klingon);

--@ error 22023
CREATE TEXT SEARCH DICTIONARY bad3 (TEMPLATE = pg_catalog.simple, Colour = blue);

--@ error 22023
CREATE TEXT SEARCH DICTIONARY bad4 (TEMPLATE = pg_catalog.simple, StopWords = '../english');

--@ error 42601
CREATE TEXT SEARCH DICTIONARY bad5 (TEMPLATE = pg_catalog.simple, Accept = perhaps);

--@ error 42704
CREATE TEXT SEARCH DICTIONARY bad6 (TEMPLATE = no_template);

--@ error 42P17
CREATE TEXT SEARCH DICTIONARY bad7 (StopWords = english);

-- Files from tsearch_data: synonym, thesaurus, ispell and hunspell samples.
CREATE TEXT SEARCH DICTIONARY syn (TEMPLATE = synonym, Synonyms = synonym_sample);
CREATE TEXT SEARCH DICTIONARY syn_cs (TEMPLATE = synonym, Synonyms = synonym_sample, CaseSensitive = true);
CREATE TEXT SEARCH DICTIONARY ispell (TEMPLATE = ispell, DictFile = ispell_sample, AffFile = ispell_sample, StopWords = english);
CREATE TEXT SEARCH DICTIONARY hunspell (TEMPLATE = ispell, DictFile = ispell_sample, AffFile = hunspell_sample);
CREATE TEXT SEARCH DICTIONARY hunspell_long (TEMPLATE = ispell, DictFile = hunspell_sample_long, AffFile = hunspell_sample_long);
CREATE TEXT SEARCH DICTIONARY hunspell_num (TEMPLATE = ispell, DictFile = hunspell_sample_num, AffFile = hunspell_sample_num);
CREATE TEXT SEARCH DICTIONARY thes (TEMPLATE = thesaurus, DictFile = thesaurus_sample, Dictionary = english_stem);

SELECT w, ts_lexize('syn', w), ts_lexize('syn_cs', w)
FROM unnest('{postgres,Postgres,postgresql,gogle,indices,Indices,unknown}'::text[]) w ORDER BY w;

SELECT d, w, ts_lexize(d, w)
FROM unnest('{ispell,hunspell,hunspell_long,hunspell_num}'::regdictionary[]) d,
     unnest('{skies,bookings,booking,foot,foots,rebook,unbook,footklubber,footballklubber,ballyklubber,the,sky,books,ex-machina,klubberfoot}'::text[]) w
ORDER BY d::text, w;

--@ error 22023
CREATE TEXT SEARCH DICTIONARY bad8 (TEMPLATE = ispell, DictFile = ispell_sample);

--@ error 22023
CREATE TEXT SEARCH DICTIONARY bad9 (TEMPLATE = thesaurus, DictFile = thesaurus_sample);

--@ error 22023
CREATE TEXT SEARCH DICTIONARY bad10 (TEMPLATE = synonym);

--@ error 22023
CREATE TEXT SEARCH DICTIONARY bad11 (TEMPLATE = synonym, Synonyms = 'Synonym-Sample');

-- Configurations and their mappings.
CREATE TEXT SEARCH CONFIGURATION lib (COPY = english);

SELECT m.maptokentype, t.alias, m.mapseqno, m.mapdict::regdictionary
FROM pg_ts_config_map m JOIN ts_token_type('default') t ON t.tokid = m.maptokentype
WHERE m.mapcfg = 'lib'::regconfig ORDER BY m.maptokentype, m.mapseqno;

ALTER TEXT SEARCH CONFIGURATION lib ALTER MAPPING FOR asciiword, asciihword, hword_asciipart WITH thes, syn, english_stem;
ALTER TEXT SEARCH CONFIGURATION lib DROP MAPPING FOR email, url, url_path;
ALTER TEXT SEARCH CONFIGURATION lib ADD MAPPING FOR tag WITH simple;
ALTER TEXT SEARCH CONFIGURATION lib DROP MAPPING IF EXISTS FOR email;

SELECT to_tsvector('lib', 'One two three supernovae stars booking tickets in postgresql, mail a@b.org, see http://x.org/y <tag> and indices'),
       to_tsquery('lib', 'supernovae & stars & postgres'), plainto_tsquery('lib', 'booking the tickets'),
       phraseto_tsquery('lib', 'one two three');

SELECT alias, token, dictionaries, dictionary, lexemes FROM ts_debug('lib', 'One two supernovae stars <tag> x@y.org');

CREATE TEXT SEARCH CONFIGURATION lib_simple (PARSER = default);
SELECT to_tsvector('lib_simple', 'Nothing mapped yet');
ALTER TEXT SEARCH CONFIGURATION lib_simple ADD MAPPING FOR asciiword, word WITH simple_stop;
ALTER TEXT SEARCH CONFIGURATION lib_simple ALTER MAPPING REPLACE simple_stop WITH ispell;
SELECT to_tsvector('lib_simple', 'The bookings were in skies and books, über alles'),
       to_tsquery('lib_simple', 'bookings & sky');

--@ error 42704
ALTER TEXT SEARCH CONFIGURATION lib DROP MAPPING FOR email;

--@ error 22023
ALTER TEXT SEARCH CONFIGURATION lib ADD MAPPING FOR nosuchtoken WITH simple;

--@ error 42704
ALTER TEXT SEARCH CONFIGURATION lib ALTER MAPPING FOR asciiword WITH no_such_dict;

-- A second configuration of the same name trips over the unique index.
--@ error 23505
CREATE TEXT SEARCH CONFIGURATION lib (COPY = simple);

--@ error 2BP01
DROP TEXT SEARCH DICTIONARY thes;

ALTER TEXT SEARCH CONFIGURATION lib_simple RENAME TO lib_plain;
SELECT cfgname, cfgparser::regproc::text FROM pg_ts_config WHERE cfgnamespace = 'public'::regnamespace ORDER BY cfgname;

-- tsvector functions on stored values.
SELECT id, tsv, setweight(tsv, 'B'), setweight(tsv, 'C', '{star,stars,book}'), strip(tsv), length(tsv),
       ts_delete(tsv, 'star'), ts_delete(tsv, '{the,book,star,reader}'), ts_filter(tsv, '{a}'), ts_filter(tsv, '{a,d}'),
       tsvector_to_array(tsv)
FROM docs WHERE id % 43 = 0 OR id > 1000 ORDER BY id;

SELECT id, u.lexeme, u.positions, u.weights FROM docs, unnest(tsv) u WHERE id IN (6, 1004, 1005) ORDER BY id, u.lexeme;

SELECT array_to_tsvector('{c,a,b,a}'), array_to_tsvector('{}'), array_to_tsvector(ARRAY['x y', 'é', '''q''']),
       'a:1 b:2'::tsvector || 'c:1 a:3'::tsvector, 'a:1A b:2'::tsvector || 'a:1B'::tsvector,
       strip('a:1 b:2'::tsvector) || 'c:5'::tsvector, ''::tsvector || 'x:2'::tsvector,
       'a:16380'::tsvector || 'b:10'::tsvector, tsvector_to_array(''::tsvector);

SELECT d1.id, d2.id, d1.tsv || d2.tsv, length(d1.tsv || d2.tsv) FROM docs d1, docs d2
WHERE d1.id IN (1, 1004) AND d2.id IN (2, 1005) ORDER BY 1, 2;

--@ error 22004
SELECT array_to_tsvector('{a,NULL}');

--@ error 2200F
SELECT array_to_tsvector('{a,""}');

--@ error 22023
SELECT setweight('a:1 b:2'::tsvector, 'x');

--@ error 22023
SELECT ts_filter('a:1A b'::tsvector, '{z}');

--@ error 22004
SELECT ts_filter('a:1A b'::tsvector, '{a,NULL}');

-- tsquery operators and functions.
SELECT a, b, a && b, a || b, !! a, a <-> b, tsquery_phrase(a, b), tsquery_phrase(a, b, 3), a @> b, a <@ b,
       a = b, a < b, numnode(a && b), querytree(a && !! b)
FROM (VALUES ('fat'::tsquery, 'rat'::tsquery), ('fat & rat', 'rat'), ('fat | cat', 'fat & cat'),
             ('!fat', 'fat'), ('a <-> b', 'a <2> b'), ('', 'x'), ('x:*', 'x:A')) t(a, b)
ORDER BY a::text, b::text;

SELECT q, querytree(q), numnode(q) FROM (VALUES ('!a'::tsquery), ('!a & !b'), ('!a | b'), ('a & !(b | !c)'),
       ('!a <-> b'), ('!(a <-> b)'), ('x:*')) t(q) ORDER BY q::text;

--@ error 22023
SELECT tsquery_phrase('a', 'b', -1);

--@ error 22023
SELECT tsquery_phrase('a', 'b', 20000);

-- Phrase search correctness.
SELECT t, q, to_tsvector('english', t) @@ q
FROM (VALUES ('the cat sat on the mat'), ('the cat and the dog sat'), ('mat on the cat'),
             ('cat, sat. mat!'), ('a fat cat sat on a fat rat'), ('cats sitting on mats')) v(t),
     (VALUES ('cat <-> sat'::tsquery), ('cat <2> sat'), ('sat <-> cat'), ('cat <3> mat'),
             ('cat <-> sat <-> mat'), ('fat <-> (cat | rat)'), ('cat <-> !sat'), ('!cat <-> sat'),
             ('cat <0> cat'), ('mat <-> cat')) w(q)
ORDER BY t, q::text;

SELECT phraseto_tsquery('english', 'cat on the mat'), to_tsvector('english', 'the cat sat on the mat') @@ phraseto_tsquery('english', 'sat on the mat'),
       to_tsvector('english', 'the cat sat in a mat') @@ phraseto_tsquery('english', 'sat on the mat'),
       to_tsvector('english', 'sat zzz zzz mat') @@ phraseto_tsquery('english', 'sat on the mat'),
       to_tsvector('english', 'sat zzz mat') @@ phraseto_tsquery('english', 'sat on the mat'),
       'a:1 b:3'::tsvector @@ 'a <2> b', 'a:1 b:3'::tsvector @@ 'a <-> b', strip('a:1 b:2'::tsvector) @@ 'a <-> b',
       'a:1 b:2 c:3'::tsvector @@ '(a <-> b) <-> c', 'a:1 b:2 c:3'::tsvector @@ 'a <-> (b <-> c)',
       'a:1 b:2 c:3'::tsvector @@ 'a <2> c & !(a <-> c)';

-- Prefix and weight restrictions.
SELECT q, count(*), min(id), max(id), array_agg(id ORDER BY id) FILTER (WHERE id % 7 = 0)
FROM docs, (VALUES ('book:*'::tsquery), ('star:*'), ('star:A'), ('star:D'), ('star:AD'), ('book:*A'), ('libr:*'),
                   ('katz:* & buch:*'), ('кошк:*'), ('étoil:*'), ('index:* | search:*'), ('!star'),
                   ('supernova <-> star'), ('book:A | book:B')) t(q)
WHERE tsv @@ q GROUP BY q ORDER BY q::text;

-- ts_rewrite, both forms.
CREATE TABLE aliases (t tsquery PRIMARY KEY, s tsquery);
INSERT INTO aliases VALUES ('supernovae', 'supernovae | sn'), ('stars & booking', 'stars & (booking | booked)'),
                           ('lazy <-> dogs', 'lazy <-> (dogs | hounds)'), ('qqq', 'zzz');

SELECT q, ts_rewrite(q, 'supernovae'::tsquery, 'sn | supernovae'::tsquery), ts_rewrite(q, 'SELECT t, s FROM aliases'),
       ts_rewrite(q, 'SELECT t, s FROM aliases WHERE numnode(t) = 1')
FROM (VALUES ('supernovae & stars'::tsquery), ('stars & booking & extra'), ('lazy <-> dogs'), ('qqq | supernovae'),
             ('nothing')) t(q)
ORDER BY q::text;

SELECT ts_rewrite('a & b'::tsquery, 'a & b', ''), ts_rewrite('a | b'::tsquery, 'a', 'c & d'),
       ts_rewrite('x <-> y'::tsquery, 'y', 'z <-> w');

--@ error 22023
SELECT ts_rewrite('a'::tsquery, 'SELECT t FROM aliases');

--@ error 42601
SELECT ts_rewrite('a'::tsquery, 'SELEC t, s FROM aliases');

--@ error 42883
SELECT ts_rewrite(ARRAY['a'::tsquery, 'b']);

-- Ranking: every normalization flag and weights arrays.
SELECT id, n, ts_rank(tsv, q, n), ts_rank_cd(tsv, q, n)
FROM docs, (VALUES (0), (1), (2), (4), (8), (16), (32), (1 | 4), (2 | 8 | 32), (63)) f(n),
     LATERAL (SELECT 'star | book | stars | sterne'::tsquery AS q) s
WHERE id IN (1004, 1005, 13, 41, 199) ORDER BY id, n;

SELECT id, ts_rank('{0.0, 0.0, 0.0, 1.0}', tsv, q), ts_rank('{1.0, 0.5, 0.25, 0.1}', tsv, q),
       ts_rank_cd('{0.05, 0.1, 0.5, 1.0}', tsv, q, 2), ts_rank_cd('{1, 1, 1, 1}', tsv, q, 32),
       ts_rank(tsv, q), ts_rank_cd(tsv, q)
FROM docs, LATERAL (SELECT to_tsquery('english', 'star & book:*') AS q) s
WHERE tsv @@ q ORDER BY id;

SELECT ts_rank_cd('a:1 b:3 a:5 b:6'::tsvector, 'a <-> b'), ts_rank_cd('a:1 b:3 a:5 b:6'::tsvector, 'a & b'),
       ts_rank('a:1 b:3 a:5 b:6'::tsvector, 'a & b'), ts_rank(strip('a:1 b:3'::tsvector), 'a & b'),
       ts_rank_cd(strip('a:1 b:3'::tsvector), 'a & b'), ts_rank('a:1A'::tsvector, 'a:B'),
       ts_rank(''::tsvector, 'a'), ts_rank('a:1'::tsvector, ''), ts_rank('a b c'::tsvector, 'a | z');

--@ error 2202E
SELECT ts_rank('{0.1, 0.2}', tsv, 'star') FROM docs WHERE id = 1;

--@ error 22023
SELECT ts_rank('{0.1, 0.2, 0.3, 1.5}', 'a'::tsvector, 'a'::tsquery);

--@ error 2202E
SELECT ts_rank_cd('{{0.1, 0.2}, {0.3, 0.4}}', 'a'::tsvector, 'a'::tsquery);

--@ error 22004
SELECT ts_rank('{0.1, 0.2, NULL, 1}', 'a'::tsvector, 'a'::tsquery);

-- Headlines: every option.
SELECT o, ts_headline('english',
    'The supernovae were bright stars. Booking tickets for the stars was hard; many readers read about stars and supernovae '
    'in the library while others booked tickets for the observatory. Stars, stars, stars: the end of the story about stars.',
    to_tsquery('english', 'star & supernovae'), o)
FROM (VALUES (''), ('StartSel=<<, StopSel=>>'), ('StartSel="<em class=""hit"">", StopSel=</em>'),
             ('MaxWords=10, MinWords=5'), ('MaxWords=4, MinWords=1, ShortWord=5'), ('ShortWord=0'),
             ('HighlightAll=true'), ('HighlightAll=true, StartSel=[, StopSel=]'),
             ('MaxFragments=2'), ('MaxFragments=3, MaxWords=6, MinWords=2, FragmentDelimiter=" ... "'),
             ('MaxFragments=1, FragmentDelimiter=|'), ('MaxFragments=10, MaxWords=3, MinWords=1')) t(o)
ORDER BY o;

SELECT ts_headline('english', 'stars <b>bold</b> &amp; supernovae'::text, 'star'),
       ts_headline('simple', 'Visit http://x.org/page about café'::text, 'café'),
       ts_headline('english', 'nothing matches here at all, nothing'::text, 'star', 'MaxWords=3, MinWords=1'),
       ts_headline('english', 'the cat sat on the mat and the cat sat again'::text, phraseto_tsquery('english', 'cat sat'), 'MaxFragments=2, MaxWords=4, MinWords=1'),
       ts_headline('english', 'Bright stars everywhere'::text, 'star'), ts_headline('stars and things', 'thing'),
       ts_headline('german', 'Die Katzen lesen Bücher über die Straße'::text, to_tsquery('german', 'buch & katz'));

SELECT id, ts_headline(lang, body, to_tsquery(lang, w), 'MaxWords=8, MinWords=3, MaxFragments=2, StartSel=*, StopSel=*')
FROM docs, (SELECT unnest('{star,book,katz,libr,кошк,étoil}'::text[]) || ':*' AS w) t
WHERE tsv @@ to_tsquery(lang, w) AND id % 9 = 0 ORDER BY id, w;

SELECT ts_headline('english', '{"a": "The stars were bright", "b": ["booking tickets", 42, true, "stars again"], "c": {"d": "no match", "stars": "key only"}}'::jsonb,
                   'star'),
       ts_headline('english', '{"a": "The stars were bright", "b": ["booking tickets", 42, true, "stars again"]}'::json,
                   to_tsquery('english', 'star | ticket'), 'StartSel=<, StopSel=>'),
       ts_headline('{"x": "stars"}'::jsonb, 'star'), ts_headline('{"x": "stars"}'::json, 'star', 'HighlightAll=true');

--@ error 42725
SELECT ts_headline('english', 'stars and things', 'thing');

--@ error 22023
SELECT ts_headline('english', 'stars', 'star', 'MaxWords=2, MinWords=5');

--@ error 22023
SELECT ts_headline('english', 'stars', 'star', 'MinWords=0');

--@ error 22023
SELECT ts_headline('english', 'stars', 'star', 'ShortWord=-1');

--@ error 22023
SELECT ts_headline('english', 'stars', 'star', 'MaxFragments=-2');

--@ error 22023
SELECT ts_headline('english', 'stars', 'star', 'Colour=red');

-- ts_stat over the library.
SELECT word, ndoc, nentry FROM ts_stat('SELECT tsv FROM docs') ORDER BY ndoc DESC, nentry DESC, word LIMIT 25;

SELECT word, ndoc, nentry FROM ts_stat('SELECT tsv FROM docs WHERE lang = ''german''::regconfig', 'a') ORDER BY word;

SELECT count(*), sum(ndoc), sum(nentry) FROM ts_stat('SELECT tsv FROM docs', 'AD');

--@ error 22023
SELECT * FROM ts_stat('SELECT title FROM docs');

-- In the query text an untyped literal compared with a regconfig is read as an oid.
--@ error 22P02
SELECT * FROM ts_stat('SELECT tsv FROM docs WHERE lang = ''german''');

-- json and jsonb to tsvector, with filters.
SELECT id, f, json_to_tsvector('english', meta::json, f), jsonb_to_tsvector('simple', meta, f)
FROM docs, (VALUES ('["string"]'::jsonb), ('["numeric"]'), ('["key"]'), ('["boolean"]'), ('["all"]'),
                   ('["string", "numeric"]'), ('"key"'), ('[]')) t(f)
WHERE id IN (5, 1004) ORDER BY id, f::text;

SELECT to_tsvector('english', meta), to_tsvector(meta::json), jsonb_to_tsvector(meta, '"all"')
FROM docs WHERE id IN (1, 1003) ORDER BY id;

--@ error 22023
SELECT json_to_tsvector('{"a": 1}'::json, '["strings"]');

--@ error 22023
SELECT jsonb_to_tsvector('{"a": 1}'::jsonb, '[1]');

--@ error 22023
SELECT jsonb_to_tsvector('{"a": 1}'::jsonb, '{"all": true}');

-- Maintaining a tsvector by trigger, compared with a generated column.
CREATE TABLE notes (
    id    int PRIMARY KEY,
    cfg   regconfig NOT NULL DEFAULT 'english',
    title text,
    body  text,
    tv1   tsvector,
    tv2   tsvector,
    gen   tsvector GENERATED ALWAYS AS (to_tsvector('english', coalesce(title, '') || ' ' || coalesce(body, ''))) STORED,
    genc  tsvector GENERATED ALWAYS AS (to_tsvector(cfg, coalesce(title, '') || ' ' || coalesce(body, ''))) STORED
);

-- A GiST index that grows row by row.
CREATE INDEX notes_gen_gist ON notes USING gist (gen tsvector_ops (siglen = 32));

CREATE TRIGGER notes_tv1 BEFORE INSERT OR UPDATE ON notes
    FOR EACH ROW EXECUTE FUNCTION tsvector_update_trigger(tv1, 'pg_catalog.english', title, body);
CREATE TRIGGER notes_tv2 BEFORE INSERT OR UPDATE ON notes
    FOR EACH ROW EXECUTE FUNCTION tsvector_update_trigger_column(tv2, cfg, title, body);

INSERT INTO notes (id, cfg, title, body)
SELECT id, CASE WHEN lang::text IN ('english', 'simple', 'german', 'french') THEN lang ELSE 'english' END, title, body
FROM docs WHERE id % 4 = 1 OR id > 1000;

INSERT INTO notes (id, title, body) VALUES (2001, NULL, 'only a body'), (2002, 'only a title', NULL), (2003, NULL, NULL);

SELECT id, cfg, title, tv1, tv2, gen, genc FROM notes WHERE id % 40 = 1 OR id > 1000 ORDER BY id;

SELECT count(*), count(*) FILTER (WHERE tv1 = gen), count(*) FILTER (WHERE tv2 = genc),
       count(*) FILTER (WHERE tv1 IS NULL), count(*) FILTER (WHERE tv2 <> tv1)
FROM notes;

SELECT id, tv1, gen FROM notes WHERE tv1 <> gen ORDER BY id LIMIT 5;

UPDATE notes SET body = body || ' Appended supernovae', cfg = 'simple' WHERE id IN (1, 5, 9, 1004) RETURNING id, cfg, tv1, tv2, genc;

SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM notes WHERE gen @@ 'supernova';
SELECT id FROM notes WHERE gen @@ 'supernova' ORDER BY id;
SELECT count(*), sum(id) FROM notes WHERE gen @@ 'book:* | star';
RESET enable_seqscan;
SELECT id FROM notes WHERE gen @@ 'supernova' ORDER BY id;
SELECT count(*), sum(id) FROM notes WHERE gen @@ 'book:* | star';

-- The trigger's arguments are only looked at when it fires.
CREATE TRIGGER notes_bad BEFORE INSERT ON notes
    FOR EACH ROW EXECUTE FUNCTION tsvector_update_trigger(no_such_column, 'pg_catalog.english', title);
--@ error 42703
INSERT INTO notes (id, title) VALUES (3001, 'x');
DROP TRIGGER notes_bad ON notes;

CREATE TRIGGER notes_bad BEFORE INSERT ON notes
    FOR EACH ROW EXECUTE FUNCTION tsvector_update_trigger(tv1, 'pg_catalog.english', id);
--@ error 42804
INSERT INTO notes (id, title) VALUES (3002, 'y');
DROP TRIGGER notes_bad ON notes;

CREATE TRIGGER notes_bad BEFORE INSERT ON notes
    FOR EACH ROW EXECUTE FUNCTION tsvector_update_trigger(tv1, 'no_such_config', title);
--@ error 22023
INSERT INTO notes (id, title) VALUES (3003, 'z');
DROP TRIGGER notes_bad ON notes;

CREATE TRIGGER notes_bad BEFORE INSERT ON notes
    FOR EACH ROW EXECUTE FUNCTION tsvector_update_trigger(tv1, 'public.no_such_config', title);
--@ error 42704
INSERT INTO notes (id, title) VALUES (3003, 'z');
DROP TRIGGER notes_bad ON notes;

CREATE TRIGGER notes_bad BEFORE INSERT ON notes
    FOR EACH ROW EXECUTE FUNCTION tsvector_update_trigger(tv1);
--@ error XX000
INSERT INTO notes (id, title) VALUES (3004, 'w');
DROP TRIGGER notes_bad ON notes;

-- COPY out and in: text, CSV, binary.
CREATE TABLE ts_copy (id int, tsv tsvector, q tsquery, lang regconfig);

COPY (SELECT id, tsv, to_tsquery(lang, 'star | book') AS q, lang FROM docs WHERE id % 60 = 0 OR id > 1000 ORDER BY id) TO STDOUT;

COPY (SELECT id, tsv, plainto_tsquery(lang, title), lang FROM docs WHERE id % 70 = 0 OR id > 1002 ORDER BY id) TO STDOUT (FORMAT csv, HEADER);

COPY (SELECT id, tsv, websearch_to_tsquery(lang, title) AS q, lang FROM docs ORDER BY id) TO '@RUN@/ts.txt';
COPY ts_copy FROM '@RUN@/ts.txt';
COPY (SELECT id, tsv, websearch_to_tsquery(lang, title) AS q, lang FROM docs ORDER BY id) TO '@RUN@/ts.csv' (FORMAT csv);
COPY ts_copy FROM '@RUN@/ts.csv' (FORMAT csv);
COPY (SELECT id, tsv, websearch_to_tsquery(lang, title) AS q, lang FROM docs ORDER BY id) TO '@RUN@/ts.bin' (FORMAT binary);
COPY ts_copy FROM '@RUN@/ts.bin' (FORMAT binary);

SELECT count(*), count(DISTINCT id), count(*) FILTER (WHERE q IS NULL) FROM ts_copy;

(SELECT id, tsv, q::text, lang FROM ts_copy EXCEPT SELECT id, tsv, websearch_to_tsquery(lang, title)::text, lang FROM docs)
UNION ALL
(SELECT id, tsv, websearch_to_tsquery(lang, title)::text, lang FROM docs EXCEPT SELECT id, tsv, q::text, lang FROM ts_copy)
ORDER BY id;

COPY ts_copy FROM STDIN;
5001	'a':1A 'b\\\\c':2 'it''s':3	'a' & !'b' <-> 'c':*	english
5002		'x' | 'y'	simple
5003	\N	\N	german
\.

SELECT id, tsv, q, lang FROM ts_copy WHERE id > 5000 ORDER BY id;

--@ error 42601
COPY ts_copy (id, tsv) FROM STDIN;
5004	'ok':1
5005	bad:0
\.

--@ error 42601
COPY ts_copy (id, q) FROM STDIN (FORMAT csv);
5006,a & b
5007,a & & b
\.

-- Parameters.
--@ bind 'star & book:*' english
SELECT id, title FROM docs WHERE tsv @@ $1::tsquery AND lang = $2::regconfig ORDER BY id LIMIT 8;

--@ binary
--@ bind 'a:1A b:2,3C ''x y'':4' 'a <-> (b | !c)' german
SELECT $1::tsvector, $2::tsquery, $1::tsvector @@ $2::tsquery, $3::regconfig, to_tsvector($3::regconfig, 'Häuser');

--@ bind '{"title": "bound stars"}' '["string", "key"]'
SELECT jsonb_to_tsvector('english', $1::jsonb, $2::jsonb);

--@ error 42601
--@ bind 'a:0'
SELECT $1::tsvector;

--@ error 42601
--@ bind 'a & (b'
SELECT $1::tsquery;

-- Indexes, one kind at a time, each asked the same questions as a
-- sequential scan: GIN without and with fast update, GiST with two signature
-- lengths.
SET max_parallel_maintenance_workers = 0;

CREATE TABLE questions (n int PRIMARY KEY, q tsquery);
INSERT INTO questions VALUES (1, 'star'), (2, 'star & book'), (3, 'star | katz'), (4, 'supernova <-> star'),
    (5, 'book:*'), (6, 'star:A'), (7, '!star'), (8, 'pend & lexeme7:*'), (9, 'star & !book'), (10, 'libr:* <2> read:*'),
    (11, 'late | pending'), (12, 'кошк:* | gato'), (13, 'zzz'), (14, 'arriv <-> pend'), (15, 'book:A | stern:A'),
    (16, 'star:* & !supernova'), (17, '!(star | book)'), (18, 'katz <-> !maus');

CREATE INDEX docs_tsv_gin ON docs USING gin (tsv) WITH (fastupdate = off);
CREATE INDEX docs_title_gin ON docs USING gin (to_tsvector('simple', title));
CREATE INDEX docs_meta_gin ON docs USING gin (jsonb_to_tsvector('english', meta, '["string", "key"]'));
CREATE INDEX aliases_q_gist ON aliases USING gist (t);

--@ error 22023
CREATE INDEX docs_tsv_gist_bad ON docs USING gist (tsv tsvector_ops (siglen = 3000));

--@ error 22023
CREATE INDEX docs_tsv_gin_bad ON docs USING gin (tsv) WITH (gin_pending_list_limit = 10);

--@ error 42704
CREATE INDEX docs_tsv_btree_bad ON docs USING hash (tsv);

ANALYZE docs;

EXPLAIN SELECT id FROM docs WHERE tsv @@ 'star & book';
EXPLAIN SELECT id FROM docs WHERE tsv @@ 'supernova <-> star';
EXPLAIN SELECT id FROM docs WHERE tsv @@ '!star';
EXPLAIN SELECT id FROM docs WHERE to_tsvector('simple', title) @@ 'stars';

CREATE TABLE answers_seq AS SELECT n, d.id FROM questions, docs d WHERE d.tsv @@ q ORDER BY n, d.id;
SELECT n, count(*), sum(id) FROM answers_seq GROUP BY n ORDER BY n;

SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM docs WHERE tsv @@ 'star & book';
CREATE TABLE answers_gin AS SELECT n, d.id FROM questions, LATERAL (SELECT id FROM docs WHERE tsv @@ q) d ORDER BY n, d.id;
(SELECT * FROM answers_seq EXCEPT SELECT * FROM answers_gin) UNION ALL (SELECT * FROM answers_gin EXCEPT SELECT * FROM answers_seq);
RESET enable_seqscan;

-- A fast-update GIN index: new rows wait in its pending list until cleaned.
DROP INDEX docs_tsv_gin;
CREATE INDEX docs_tsv_gin_fast ON docs USING gin (tsv) WITH (fastupdate = on, gin_pending_list_limit = 64);

INSERT INTO docs (id, lang, title, body)
SELECT 400 + g, 'english', 'Pending ' || g, 'pending stars ' || repeat('book ', g % 5) || 'lexeme' || g FROM generate_series(1, 60) g;

INSERT INTO docs (id, lang, title, body)
SELECT 500 + g, 'simple', 'Late ' || g, 'late arrival pending ' || g FROM generate_series(1, 20) g;

CREATE TABLE answers_seq_more AS SELECT n, d.id FROM questions, docs d WHERE d.tsv @@ q ORDER BY n, d.id;
SELECT n, count(*), sum(id) FROM answers_seq_more GROUP BY n ORDER BY n;

SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM docs WHERE tsv @@ 'pend & lexeme7:*';
CREATE TABLE answers_pending AS SELECT n, d.id FROM questions, LATERAL (SELECT id FROM docs WHERE tsv @@ q) d ORDER BY n, d.id;
(SELECT * FROM answers_seq_more EXCEPT SELECT * FROM answers_pending) UNION ALL (SELECT * FROM answers_pending EXCEPT SELECT * FROM answers_seq_more);

SELECT gin_clean_pending_list('docs_tsv_gin_fast'::regclass) > 0, gin_clean_pending_list('docs_tsv_gin_fast'::regclass);

CREATE TABLE answers_cleaned AS SELECT n, d.id FROM questions, LATERAL (SELECT id FROM docs WHERE tsv @@ q) d ORDER BY n, d.id;
(SELECT * FROM answers_seq_more EXCEPT SELECT * FROM answers_cleaned) UNION ALL (SELECT * FROM answers_cleaned EXCEPT SELECT * FROM answers_seq_more);

--@ error 42809
SELECT gin_clean_pending_list('docs_pkey'::regclass);
RESET enable_seqscan;

-- GiST, default and short signatures.
DROP INDEX docs_tsv_gin_fast;
CREATE INDEX docs_tsv_gist ON docs USING gist (tsv);
SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM docs WHERE tsv @@ 'star & book';
CREATE TABLE answers_gist AS SELECT n, d.id FROM questions, LATERAL (SELECT id FROM docs WHERE tsv @@ q) d ORDER BY n, d.id;
(SELECT * FROM answers_seq_more EXCEPT SELECT * FROM answers_gist) UNION ALL (SELECT * FROM answers_gist EXCEPT SELECT * FROM answers_seq_more);
RESET enable_seqscan;

DROP INDEX docs_tsv_gist;
CREATE INDEX docs_tsv_gist_small ON docs USING gist (tsv tsvector_ops (siglen = 16));
SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM docs WHERE tsv @@ '!star';
CREATE TABLE answers_gist_small AS SELECT n, d.id FROM questions, LATERAL (SELECT id FROM docs WHERE tsv @@ q) d ORDER BY n, d.id;
(SELECT * FROM answers_seq_more EXCEPT SELECT * FROM answers_gist_small) UNION ALL (SELECT * FROM answers_gist_small EXCEPT SELECT * FROM answers_seq_more);

SELECT c.relname, c.reloptions, i.indisvalid, pg_get_indexdef(c.oid)
FROM pg_class c JOIN pg_index i ON i.indexrelid = c.oid
WHERE i.indrelid IN ('docs'::regclass, 'aliases'::regclass) ORDER BY c.relname;

SELECT id, title FROM docs WHERE to_tsvector('simple', title) @@ 'stars | sterne' ORDER BY id;
EXPLAIN (COSTS OFF) SELECT id FROM docs WHERE jsonb_to_tsvector('english', meta, '["string", "key"]') @@ 'author3 & read';
SELECT id, meta ->> 'note' FROM docs WHERE jsonb_to_tsvector('english', meta, '["string", "key"]') @@ 'author3 & read' ORDER BY id;

EXPLAIN (COSTS OFF) SELECT t FROM aliases WHERE t <@ 'supernovae & stars & booking'::tsquery;
SELECT t, s FROM aliases WHERE t <@ 'supernovae & stars & booking'::tsquery ORDER BY t;
SELECT t, s FROM aliases WHERE t @> 'stars'::tsquery ORDER BY t;
RESET enable_seqscan;
SELECT t, s FROM aliases WHERE t <@ 'supernovae & stars & booking'::tsquery ORDER BY t;

-- Rebuild the GIN index with fast update on, and check it again after changes.
DROP INDEX docs_tsv_gist_small;
CREATE INDEX docs_tsv_gin2 ON docs USING gin (tsv) WITH (fastupdate = on);
SET enable_seqscan = off;
UPDATE docs SET title = title || ' Stars' WHERE id % 17 = 0 AND id < 300;
DELETE FROM docs WHERE id BETWEEN 400 AND 430;
SELECT gin_clean_pending_list('docs_tsv_gin2'::regclass) > 0;
EXPLAIN (COSTS OFF) SELECT id FROM docs WHERE tsv @@ 'star & book';
CREATE TABLE answers_gin2 AS SELECT n, d.id FROM questions, LATERAL (SELECT id FROM docs WHERE tsv @@ q) d ORDER BY n, d.id;
RESET enable_seqscan;
CREATE TABLE answers_seq2 AS SELECT n, d.id FROM questions, docs d WHERE d.tsv @@ q ORDER BY n, d.id;
(SELECT * FROM answers_seq2 EXCEPT SELECT * FROM answers_gin2) UNION ALL (SELECT * FROM answers_gin2 EXCEPT SELECT * FROM answers_seq2);
SELECT n, count(*), sum(id) FROM answers_seq2 GROUP BY n ORDER BY n;

ALTER INDEX docs_tsv_gin2 SET (fastupdate = off);
SELECT relname, reloptions FROM pg_class WHERE relname = 'docs_tsv_gin2';

-- A search page: query, rank, highlight, paginate, facet counts.
CREATE FUNCTION search(term text, cfg regconfig, page int, per_page int)
RETURNS TABLE (rank_no bigint, id int, title text, score real, snippet text)
LANGUAGE sql STABLE
BEGIN ATOMIC
    SELECT row_number() OVER (ORDER BY ts_rank_cd(d.tsv, q, 1) DESC, d.id),
           d.id, d.title, ts_rank_cd(d.tsv, q, 1),
           ts_headline(d.lang, d.body, q, 'MaxWords=12, MinWords=4, StartSel=[, StopSel=]')
    FROM docs d, websearch_to_tsquery(cfg, term) q
    WHERE d.tsv @@ q
    ORDER BY ts_rank_cd(d.tsv, q, 1) DESC, d.id
    LIMIT per_page OFFSET (page - 1) * per_page;
END;

SELECT * FROM search('stars books', 'english', 1, 5);
SELECT * FROM search('stars books', 'english', 2, 5);
SELECT * FROM search('supernovae -booking', 'english', 1, 10);
SELECT * FROM search('libraries or bibliothek', 'english', 1, 4);
SELECT * FROM search('libraries or bibliothek', 'english', 3, 4);
SELECT * FROM search('Bücher', 'german', 1, 10);

SELECT meta ->> 'author' AS author, count(*), round(avg(ts_rank(tsv, q))::numeric, 6), min(id)
FROM docs, to_tsquery('english', 'star | book') q
WHERE tsv @@ q AND meta IS NOT NULL
GROUP BY ROLLUP (meta ->> 'author') ORDER BY author NULLS LAST;

SELECT lang, (meta ->> 'year')::int / 5 * 5 AS period, count(*)
FROM docs WHERE tsv @@ to_tsquery('simple', 'stars | sterne | estrellas | звёзды | étoiles')
GROUP BY CUBE (lang, (meta ->> 'year')::int / 5 * 5) ORDER BY lang::text NULLS LAST, period NULLS LAST;

SELECT word, ndoc FROM ts_stat($$SELECT tsv FROM docs WHERE tsv @@ 'star'$$) ORDER BY ndoc DESC, word LIMIT 10;

-- Text search objects in the catalogs, renamed and dropped.
ALTER TEXT SEARCH DICTIONARY syn RENAME TO synonyms;
CREATE SCHEMA tsx;
ALTER TEXT SEARCH CONFIGURATION lib SET SCHEMA tsx;
SELECT to_tsvector('tsx.lib', 'postgresql supernovae'), 'tsx.lib'::regconfig::oid = (SELECT oid FROM pg_ts_config WHERE cfgname = 'lib');
--@ error 42704
SELECT to_tsvector('lib', 'x');
DROP TEXT SEARCH CONFIGURATION lib_plain;
--@ error 2BP01
DROP TEXT SEARCH DICTIONARY synonyms;
DROP TEXT SEARCH CONFIGURATION tsx.lib;
DROP TEXT SEARCH DICTIONARY synonyms, thes;
SELECT dictname FROM pg_ts_dict WHERE dictnamespace = 'public'::regnamespace ORDER BY dictname;

-- GiST indexes grow by insertion with a random tie-break, so their pages
-- differ from run to run; rebuild them last, before index sizes are compared.
REINDEX INDEX notes_gen_gist;
REINDEX INDEX aliases_q_gist;
