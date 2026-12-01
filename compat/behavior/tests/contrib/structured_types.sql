-- The contrib modules with structured types of their own: hstore, ltree,
-- cube, seg, intarray, isn and earthdistance.  Each is installed at an old
-- version and updated, its member objects counted, and its values kept in a
-- table of a few hundred computed rows: read in text and binary, bound as
-- parameters, copied out and in, cast, sorted, grouped, indexed with every
-- operator class the module has, changed in place, and fed bad input.

CREATE VIEW ext_members AS
SELECT e.extname, (pg_identify_object(d.classid, d.objid, d.objsubid)).type AS kind,
       pg_describe_object(d.classid, d.objid, d.objsubid) AS member
FROM pg_depend d JOIN pg_extension e ON d.refclassid = 'pg_extension'::regclass AND d.refobjid = e.oid
WHERE d.deptype = 'e';

SELECT name, version, installed, superuser, trusted, relocatable, schema, requires
FROM pg_available_extension_versions
WHERE name IN ('hstore', 'ltree', 'cube', 'seg', 'intarray', 'isn', 'earthdistance')
ORDER BY name, version;

--@ error 42704
CREATE EXTENSION earthdistance;

CREATE EXTENSION hstore VERSION '1.4';
CREATE EXTENSION ltree VERSION '1.1';
CREATE EXTENSION cube VERSION '1.2';
CREATE EXTENSION seg VERSION '1.1';
CREATE EXTENSION intarray VERSION '1.2';
CREATE EXTENSION isn VERSION '1.1';
CREATE EXTENSION earthdistance VERSION '1.1';

SELECT extname, extversion FROM pg_extension ORDER BY extname;
SELECT extname, kind, count(*) FROM ext_members GROUP BY 1, 2 ORDER BY 1, 2;

SELECT p.oid::regprocedure, p.proparallel FROM pg_proc p
JOIN pg_depend d ON d.classid = 'pg_proc'::regclass AND d.objid = p.oid AND d.deptype = 'e'
WHERE d.refobjid = (SELECT oid FROM pg_extension WHERE extname = 'seg') ORDER BY 1::text;

ALTER EXTENSION hstore UPDATE;
ALTER EXTENSION ltree UPDATE;
ALTER EXTENSION cube UPDATE;
ALTER EXTENSION seg UPDATE;
ALTER EXTENSION intarray UPDATE;
ALTER EXTENSION isn UPDATE;
ALTER EXTENSION earthdistance UPDATE;

SELECT extname, extowner::regrole, extnamespace::regnamespace, extrelocatable, extversion, extconfig, extcondition
FROM pg_extension ORDER BY extname;
SELECT extname, kind, count(*) FROM ext_members GROUP BY 1, 2 ORDER BY 1, 2;
SELECT extname, member FROM ext_members WHERE kind IN ('type', 'cast', 'operator class', 'operator family')
ORDER BY extname, member;

SELECT p.oid::regprocedure, p.proparallel FROM pg_proc p
JOIN pg_depend d ON d.classid = 'pg_proc'::regclass AND d.objid = p.oid AND d.deptype = 'e'
WHERE d.refobjid = (SELECT oid FROM pg_extension WHERE extname = 'seg') ORDER BY 1::text;

SELECT t.typname, t.typlen, t.typalign, t.typstorage, t.typsend::text, t.typreceive::text, t.typsubscript::text,
       t.typbasetype::regtype
FROM pg_type t JOIN pg_depend d ON d.classid = 'pg_type'::regclass AND d.objid = t.oid AND d.deptype = 'e'
WHERE t.typelem = 0 ORDER BY t.typname;

-- An EAN-13 check digit, for computed book and product numbers.
CREATE FUNCTION ean(d12 text) RETURNS text LANGUAGE sql IMMUTABLE
RETURN d12 || ((10 - (SELECT sum(substr(d12, i, 1)::int * CASE WHEN i % 2 = 0 THEN 3 ELSE 1 END)
                      FROM generate_series(1, 12) i) % 10) % 10)::text;

CREATE TABLE things (
    id    int PRIMARY KEY,
    h     hstore,
    path  ltree,
    paths ltree[],
    lq    lquery,
    tq    ltxtquery,
    c     cube,
    s     seg,
    ia    int[],
    qi    query_int,
    book  isbn13,
    code  ean13,
    mag   issn,
    score ismn,
    prod  upc,
    pos   earth
);

INSERT INTO things
SELECT g,
       hstore(ARRAY['id', 'k' || g % 5, 'name', 'grp'],
              ARRAY[g::text, (g % 7)::text, (ARRAY['ann', 'Bob', 'çé', '日本', 'x y', 'q"t'])[1 + g % 6],
                    CASE WHEN g % 11 = 0 THEN NULL ELSE 'g' || g % 3 END]),
       p,
       ARRAY[p, subpath(p, 0, 2), ('Tag.t' || g % 4)::ltree],
       (ARRAY['Top.*', '*.Physics.*', 'Top.Arts|Sports.*{1}', '*.L1|L2.*', '!Top.*', '*.n1*', '*{2}', 'Top.sci*@.*'])[1 + g % 8]::lquery,
       (ARRAY['Physics', 'Arts & !Music', 'n1*', 'L3 | Chess', 'top@', '!Hobbies'])[1 + g % 6]::ltxtquery,
       CASE g % 3
       WHEN 0 THEN cube(ARRAY[g % 17, g % 13, g % 7]::float8[])
       WHEN 1 THEN cube(ARRAY[g % 10, g % 9]::float8[], ARRAY[g % 10 + g % 4, g % 9 + 1.5]::float8[])
       ELSE cube(g / 10.0) END,
       CASE g % 5
       WHEN 0 THEN (g % 20 || ' .. ' || g % 20 + g % 7)::seg
       WHEN 1 THEN ('~' || g / 8.0)::seg
       WHEN 2 THEN ('<' || g % 30)::seg
       WHEN 3 THEN (g % 40 || '(+-)' || (g % 4) / 2.0)::seg
       ELSE ('>' || g % 25 || ' .. <' || g % 25 + 10)::seg END,
       CASE WHEN g % 17 = 0 THEN NULL
            ELSE ARRAY(SELECT (g * j) % 50 FROM generate_series(1, g % 8) j) END,
       (ARRAY['1', '2 & 3', '4 | !5', '(6 | 7) & !8', '!9', '10 & (11 | 12 | 13)'])[1 + g % 6]::query_int,
       ean('978' || lpad((g::bigint * 3141592653 % 1000000000)::text, 9, '0'))::isbn13,
       ean((ARRAY['400', '590', '760', '871', '978', '979'])[1 + g % 6] || lpad((g::bigint * 79197 % 1000000000)::text, 9, '0'))::ean13,
       ean('977' || lpad((g * 7919 % 10000000)::text, 7, '0') || '00')::issn,
       ean('9790' || lpad((g::bigint * 271828 % 100000000)::text, 8, '0'))::ismn,
       ean('0' || lpad((g::bigint * 1618033 % 100000000000)::text, 11, '0'))::upc,
       ll_to_earth(-80 + (g * 7) % 160, -170 + (g * 13) % 340)
FROM generate_series(1, 300) g,
     LATERAL (SELECT ('Top.' || (ARRAY['Science', 'Arts', 'Sports', 'Hobbies'])[1 + g % 4] || '.'
                     || (ARRAY['Astronomy', 'Physics', 'Music', 'Ball_games', 'Chess', 'Pottery'])[1 + g % 6]
                     || CASE WHEN g % 3 = 0 THEN '' ELSE '.L' || g % 10 END || '.n' || g)::ltree AS p) s;

INSERT INTO things (id) VALUES (1001);

INSERT INTO things VALUES
(1002, '', '', '{}', '*', 'a', '(0)', '0', '{}', '1', '978-0-00-000000-2', '0000000000000', '0000-0000', 'M-0000-0000-1', '000000000000', '(6378168, 0, 0)'),
(1003, hstore(ARRAY(SELECT 'key' || i FROM generate_series(1, 400) i), ARRAY(SELECT repeat('v', i) FROM generate_series(1, 400) i)),
 (SELECT string_agg('l' || i, '.') FROM generate_series(1, 500) i)::ltree, ARRAY[repeat('z', 1000)::ltree], 'l1.*.l500',
 'l250 & l499 & !l501', cube(ARRAY(SELECT i::float8 FROM generate_series(1, 100) i)), '-1e30 .. 1e30',
 ARRAY(SELECT i FROM generate_series(1, 500) i), '1 & 2 & 3 & 4 & 5', '979-10-90636-07-1', '9999999999994', '9999-9994',
 'M-2306-7118-7', '999999999993', ll_to_earth(90, 180)),
(1004, '"ключ"=>"значение", "😀"=>"Ωμέγα", "a\"b"=>"c\\d", "nul"=>NULL, "empty"=>""', 'x.Y_z-9', NULL, 'x*.*', 'y_z',
 '(1e-300, -1e300),(-0, 0)', '-0.0001 .. 0.0001', '{-2147483648,2147483647,0,-1}', '!(1 & !2)', '978-1-4028-9462-6', '0012345678905',
 '0378-5955', '979-0-2600-0043-8', '012345678905', ll_to_earth(-90, -180)),
(1005, 'a=>1, a=>2, b=>3', 'a_b-c.D9', '{a,b.c}', 'a@*|b%', 'a% | b*@', '(1,2,3)', '1 .. 1', '{5,5,1,5}', '(((1)))',
 '9780393040029', '978-0-393-04002-9', '1234-5679', '979-0-060-11561-5', '036000291452', ll_to_earth(0, 0));

SELECT id, h, path, paths, lq, tq, c, s, ia, qi, book, code, mag, score, prod, pos
FROM things WHERE id % 23 = 0 OR id > 1000 AND id <> 1003 ORDER BY id;

SELECT id, length(h::text), nlevel(path), cube_dim(c), s, cardinality(ia), book, latitude(pos), longitude(pos)
FROM things WHERE id = 1003;

-- Binary: hstore, ltree, lquery, ltxtquery, cube and earth have send functions.
--@ binary
SELECT id, h, path, paths, lq, tq, c, pos FROM things WHERE id % 41 = 0 OR id IN (1001, 1002, 1004, 1005) ORDER BY id;

--@ binary
SELECT h, path, c FROM things WHERE id = 1003;

-- seg, query_int and the isn types have none.
--@ binary
--@ error 42883
SELECT s FROM things WHERE id = 1;

--@ binary
--@ error 42883
SELECT qi FROM things WHERE id = 1;

--@ binary
--@ error 42883
SELECT book FROM things WHERE id = 1;

--@ binary
SELECT id, ia, s::text, book::text, prod::text FROM things WHERE id IN (2, 1004) ORDER BY id;

-- hstore.
SELECT id, h -> 'name', h -> ARRAY['id', 'grp'], h ? 'grp', h ?& ARRAY['id', 'k1'], h ?| ARRAY['k3', 'k4'],
       h @> 'grp=>g1', 'k2=>2' <@ h, h - 'name'::text, h - ARRAY['id', 'name'], h - 'grp=>g0'::hstore,
       h || 'extra=>yes', akeys(h), avals(h), hstore_to_array(h), hstore_to_matrix(h), h['name'], h['nope']
FROM things WHERE id BETWEEN 1 AND 12 OR id IN (1001, 1002, 1004, 1005) ORDER BY id;

SELECT id, exist(h, 'grp'), defined(h, 'grp'), isexists(h, 'k1'), isdefined(h, 'k1'), exists_all(h, '{id,grp}'),
       exists_any(h, '{zz,id}'), fetchval(h, 'id'), delete(h, 'id'::text), delete(h, '{id,name}'::text[]), delete(h, 'grp=>g2'::hstore),
       slice(h, '{id,name,zz}'), slice_array(h, '{id,name,zz}'), hs_concat(h, 'id=>0'), hs_contains(h, 'id=>11'),
       hs_contained('id=>11', h), tconvert('k', 'v'), hstore('k', NULL), hstore_version_diag(h)
FROM things WHERE id IN (11, 22, 1002, 1004) ORDER BY id;

SELECT id, (each(h)).* FROM things WHERE id IN (1, 1004, 1005) ORDER BY id, 2;
SELECT id, skeys(h) AS k, svals(h) AS v FROM things WHERE id IN (6, 1004) ORDER BY id, k;

SELECT id, hstore_to_json(h), hstore_to_jsonb(h), hstore_to_json_loose(h), hstore_to_jsonb_loose(h), h::json, h::jsonb
FROM things WHERE id IN (3, 33, 1002, 1004) ORDER BY id;

SELECT hstore_to_json_loose('n=>1.5, t=>t, f=>false, e=>1e3, s=>"01", z=>NULL, neg=>-0'), %% 'a=>1, b=>NULL'::hstore,
       %# 'a=>1, b=>2'::hstore, ARRAY['a', '1', 'b', '2']::hstore, hstore(ARRAY[['x', 'y'], ['z', 'w']]),
       hstore(row(1, 'two', NULL::int)), hstore('{a,b}'::text[], '{1,NULL}'::text[]);

CREATE TYPE named AS (id int, name text, grp text);
SELECT id, populate_record(row(0, 'x', 'y')::named, h), row(0, 'x', 'y')::named #= h FROM things WHERE id IN (1, 11, 1001) ORDER BY id;

SELECT h -> 'grp' AS grp, count(*), min(h -> 'id'), sum((h -> 'k' || ((h -> 'id')::int % 5))::int) FROM things WHERE id <= 300 GROUP BY 1 ORDER BY 1 NULLS FIRST;
SELECT h, count(*) FROM things WHERE id <= 60 OR id > 1000 GROUP BY h ORDER BY h NULLS FIRST LIMIT 8;
SELECT count(DISTINCT h), (array_agg(h ORDER BY h))[1], (array_agg(h ORDER BY h DESC NULLS LAST))[1] FROM things WHERE id <> 1003;

--@ error 42883
SELECT min(h) FROM things;
SELECT h #<# 'a=>1', h #<=# 'id=>5', h #># 'id=>5', h #>=# 'id=>5', hstore_cmp(h, 'id=>5'), h = h, h <> 'a=>1',
       hstore_hash(h), hstore_hash_extended(h, 7)
FROM things WHERE id IN (5, 1002, 1005) ORDER BY id;

UPDATE things SET h['name'] = upper(h['name']), h['new'] = 'added' WHERE id % 50 = 1;
SELECT id, h FROM things WHERE id % 50 = 1 ORDER BY id;

--@ error 42601
SELECT 'a=>'::hstore;

--@ error 42601
SELECT '"a"=>"b" junk'::hstore;

--@ error 42601
SELECT ' a = > b '::hstore;

SELECT 'a=>b,,c=>d'::hstore, 'a=>b,'::hstore, '""=>""'::hstore, 'NULL=>null, "NULL"=>"null"'::hstore;

--@ error 2202E
SELECT hstore(ARRAY['a', 'b', 'c']);

--@ error 2202E
SELECT hstore('{a,b}'::text[], '{1}'::text[]);

SELECT hstore(ARRAY['x', NULL]), hstore(ARRAY[]::text[]), hstore('{}'::text[], '{}'::text[]);

--@ error 22004
SELECT hstore(ARRAY[NULL, 'x']);

--@ error 22004
SELECT hstore(ARRAY[NULL, 'x'], ARRAY['y', 'z']);

SELECT count(*) FROM things WHERE h[1] IS NULL;

--@ error 0A000
SELECT h[1:2] FROM things;

--@ error 0A000
SELECT h['a']['b'] FROM things;

-- ltree, lquery and ltxtquery.
SELECT id, path, nlevel(path), CASE WHEN nlevel(path) >= 3 THEN subltree(path, 1, 3) END, CASE WHEN nlevel(path) >= 3 THEN subpath(path, 1) END, CASE WHEN nlevel(path) >= 2 THEN subpath(path, -2) END,
       CASE WHEN nlevel(path) >= 3 THEN subpath(path, 1, -1) END,
       index(path, 'Physics'), index(path, ('n' || id)::ltree, -1), path || 'leaf', 'root' || path, path || 'x.y'::ltree,
       ltree2text(path), lca(path, 'Top.Science.Physics.L9'), path @> 'Top.Science', 'Top' @> path, path <@ 'Top.Arts'
FROM things WHERE id BETWEEN 1 AND 14 OR id IN (1002, 1004, 1005) ORDER BY id;

SELECT id, path, path ~ lq, lq ~ path, path @ tq, tq @ path, path ? ARRAY[lq, '*.n2*'::lquery],
       ARRAY[lq] ? path, paths ~ lq, paths @ tq, paths @> 'Top.Arts', paths <@ 'Top', 'Top.Science' <@ paths
FROM things WHERE id BETWEEN 1 AND 16 OR id IN (1002, 1004, 1005) ORDER BY id;

SELECT id, paths ?@> 'Top.Sports.Ball_games.L5.n15', paths ?<@ 'Tag', paths ?~ '*.t2', paths ?@ 'n1*',
       paths ^@> 'Top', paths ^<@ 'Tag', paths ^~ 'Tag.*', paths ^@ 'Tag', path ^@> 'Top', path ^<@ 'Top',
       path ^~ 'Top.*', path ^@ 'Arts', 'Arts' ^@ path, lq ^~ path, path ^? ARRAY[lq], ARRAY[lq] ^? path,
       paths ^? ARRAY[lq], ARRAY[lq] ^? paths, tq ^@ paths, 'Tag' ^@> paths, paths ^@> 'Tag', 'Top' ^<@ paths
FROM things WHERE id BETWEEN 10 AND 20 ORDER BY id;

SELECT lca(ARRAY['1.2.3', '1.2.4.5', '1.2']::ltree[]), lca('a.b', 'a.c'), lca('a.b.c', 'a.b.c.d', 'a.b.e'),
       lca('a.b', 'a.b', 'a.b', 'a.b'), lca('a.x', 'a.y', 'a.z', 'a.w', 'a.v'), lca('a', 'a', 'a', 'a', 'a', 'b'),
       lca('q.r', 'q.r', 'q.r', 'q.r', 'q.r', 'q.r', 'q.r'), lca('m.n', 'm.n', 'm.n', 'm.n', 'm.n', 'm.n', 'm.n', 'm.o'),
       text2ltree('a.b'), ltree_addltree('a', 'b'), ltree_addtext('a', 'b'), ltree_textadd('b', 'a'),
       ltree_isparent('a', 'a.b'), ltree_risparent('a.b', 'a'), ltq_regex('a.b', '*.b'), ltq_rregex('*.b', 'a.b'),
       lt_q_regex('a.b', '{a.*}'), lt_q_rregex('{a.*}', 'a.b'), ltxtq_exec('a.b', 'b'), ltxtq_rexec('b', 'a.b'),
       ltree_cmp('a.b', 'a.c'), hash_ltree('a.b'), hash_ltree_extended('a.b', 3);

SELECT _ltree_isparent('{a.b,c}', 'a.b.c'), _ltree_r_isparent('a', '{a.b,c}'), _ltree_risparent('{a.b,c}', 'a'),
       _ltree_r_risparent('a.b.c', '{a.b,c}'), _ltq_regex('{a.b,c}', 'c'), _ltq_rregex('c', '{a.b,c}'),
       _lt_q_regex('{a.b,c}', '{a.*,x}'), _lt_q_rregex('{a.*,x}', '{a.b,c}'), _ltxtq_exec('{a.b,c}', 'b'),
       _ltxtq_rexec('b', '{a.b,c}'), _ltree_extract_isparent('{a.b,c}', 'a.b.c'), _ltree_extract_risparent('{a.b,c}', 'a'),
       _ltq_extract_regex('{a.b,c}', 'c'), _ltxtq_extract_exec('{a.b,c}', 'b');

SELECT p, p ~ 'Top.*{1,2}.Physics.*' AS q1, p ~ 'Top.!Arts.*' AS q2, p ~ '*.Ball%.*' AS q3, p ~ '*.l*%.*' AS q4,
       p ~ 'top@.*' AS q5, p ~ 'Top.*{,1}' AS q6, p ~ 'Top.*{2,}' AS q7, p ~ '*.Physics|Music{1}.*' AS q8,
       p ~ '*.!n1*.*' AS q9, p @ 'top@ & phys*@ & !arts' AS t1, p @ 'L%' AS t2
FROM (SELECT DISTINCT subpath(path, 0, 3) AS p FROM things WHERE id <= 300) x ORDER BY p;

SELECT path, count(*) FROM things WHERE id <= 300 GROUP BY subpath(path, 0, 2), path HAVING count(*) > 0 ORDER BY path LIMIT 10;
SELECT subpath(path, 0, 2) AS top, count(*), (array_agg(path ORDER BY path))[1], (array_agg(path ORDER BY path DESC))[1] FROM things WHERE id <= 300 GROUP BY 1 ORDER BY 1;
SELECT DISTINCT lq::text FROM things WHERE id <= 300 ORDER BY 1;
SELECT path FROM things WHERE id <= 40 ORDER BY path DESC LIMIT 12;

--@ error 42601
SELECT 'a..b'::ltree;

--@ error 42601
SELECT 'a.b.'::ltree;

--@ error 42601
SELECT 'a.b c'::ltree;

--@ error 42601
SELECT 'Ünï.école'::ltree;

--@ error 42601
SELECT 'Ünï*.*'::lquery;

--@ error 42601
SELECT 'école'::ltxtquery;

--@ error 42622
SELECT repeat('x', 1001)::ltree;

--@ error 42601
SELECT 'a.*{2,1}'::lquery;

--@ error 42601
SELECT 'a.!'::lquery;

--@ error 42601
SELECT 'a & '::ltxtquery;

--@ error 42601
SELECT '(a | b'::ltxtquery;

--@ error 22004
SELECT '{a,NULL}'::ltree[] @> 'a';

--@ error 22023
SELECT subpath('a.b.c', 5);

--@ error 22023
SELECT subltree('a.b.c', 2, 1);

-- cube.
SELECT id, c, cube_dim(c), cube_is_point(c), cube_size(c), cube_ll_coord(c, 1), cube_ur_coord(c, 1), c -> 1,
       c ~> 1, c ~> 2, cube_coord(c, 1), cube_coord_llur(c, 1), cube_subset(c, ARRAY[1, 1]), cube_enlarge(c, 0.5, 3),
       cube(c, 9.5), cube(c, 1, 2), cube_union(c, '(1,1)'), cube_inter(c, '(0,0),(5,5)')
FROM things WHERE id BETWEEN 1 AND 12 OR id IN (1002, 1004, 1005) ORDER BY id;

SELECT id, c, c && '(2,2),(6,6)', c @> '(3,3)', '(0,0),(10,10)' @> c, c <@ '(0,0,0),(20,20,20)',
       round((c <-> '(5,5)')::numeric, 6), c <#> '(5,5)', round((c <=> '(5,5)')::numeric, 6),
       round(cube_distance(c, '(1,2,3)')::numeric, 6), distance_taxicab(c, '(1)'), distance_chebyshev(c, '(1)'),
       cube_cmp(c, '(1,1)'), c < '(1,1)', c = '(3)', c <> '(3)', cube_contains(c, '(3,3)'), cube_contained(c, '(0),(9)'),
       cube_overlap(c, '(2),(3)'), cube_eq(c, c), cube_lt(c, '(5)'), cube_le(c, '(5)'), cube_gt(c, '(5)'), cube_ge(c, '(5)'), cube_ne(c, '(5)')
FROM things WHERE id BETWEEN 1 AND 15 ORDER BY id;

SELECT cube(1), cube(1, 2), cube(ARRAY[1, 2]), cube(ARRAY[1, 2], ARRAY[3, 0]), cube('(1,2)'::cube, 3),
       cube('(1,2),(3,4)'::cube, 5, 6), '(1,2),(1,2)'::cube, '1,2,3'::cube, '[(1,2),(3,4)]'::cube, '(1e300),(-1e300)'::cube,
       ' ( 1 , 2 ) '::cube, cube_union('(0,0)', '(1,1,1)'), cube_inter('(0),(1)', '(2),(3)'), cube_enlarge('(1,1),(2,2)', -1, 2),
       cube_subset('(1,2,3),(4,5,6)', ARRAY[3, 1]), cube_size('(1e300),(-1e300)');

SELECT c, count(*) FROM things WHERE id <= 300 GROUP BY c HAVING count(*) > 1 ORDER BY c LIMIT 10;
SELECT (array_agg(c ORDER BY c))[1], (array_agg(c ORDER BY c DESC))[1], count(DISTINCT c) FROM things WHERE id <> 1003;

--@ error 42883
SELECT max(c) FROM things;
SELECT c FROM things WHERE id <= 30 ORDER BY c DESC, id;

--@ error 22P02
SELECT '(1,2'::cube;

--@ error 22P02
SELECT '(1,2),(3)'::cube;

--@ error 22P02
SELECT 'abc'::cube;

--@ error 54000
SELECT cube(ARRAY(SELECT 1::float8 FROM generate_series(1, 101)));

--@ error 2202E
SELECT cube_subset('(1,2)', ARRAY[3]);

--@ error 2202E
SELECT cube(ARRAY[1, 2], ARRAY[3]);

--@ error 22P02
SELECT ('(' || (SELECT string_agg('1', ',') FROM generate_series(1, 101)) || ')')::cube;

--@ error 2202E
SELECT '(1,2)'::cube -> 5;

--@ error 2202E
SELECT '(1,2)'::cube ~> 0;

-- seg.
SELECT id, s, seg_lower(s), seg_upper(s), seg_center(s), seg_size(s), s && '5 .. 10', s @> '3', s <@ '0 .. 50',
       s << '20', s >> '5', s &< '10', s &> '10', s < '10', s = '10', s <> '10', seg_cmp(s, '10'), seg_overlap(s, '1 .. 2'),
       seg_contains(s, '1'), seg_contained(s, '0 .. 1'), seg_left(s, '1'), seg_right(s, '1'), seg_over_left(s, '1'),
       seg_over_right(s, '1'), seg_lt(s, '1'), seg_le(s, '1'), seg_gt(s, '1'), seg_ge(s, '1'), seg_different(s, '1')
FROM things WHERE id BETWEEN 1 AND 15 OR id > 1000 ORDER BY id;

SELECT '1.10'::seg, '1.1e1'::seg, '-1 ..'::seg, '.. 1'::seg, '1.5 .. 1.50'::seg, '5(+-)0.25'::seg,
       '~6.5 .. >7.000'::seg, '<1 .. 2'::seg, '0.000001 .. 1e10'::seg, '1 .. 1'::seg, '12345678901234567890'::seg;

SELECT s, count(*) FROM things WHERE id <= 300 GROUP BY s HAVING count(*) > 1 ORDER BY s LIMIT 10;
SELECT (array_agg(s ORDER BY s))[1], (array_agg(s ORDER BY s DESC))[1], count(DISTINCT s) FROM things;
SELECT s, id FROM things WHERE id <= 25 ORDER BY s, id;

--@ error 42601
SELECT '1 .. 2 .. 3'::seg;

--@ error 42601
SELECT '..'::seg;

--@ error 42601
SELECT 'abc'::seg;

--@ error 22023
SELECT '2 .. 1'::seg;

--@ error 42601
SELECT '1(+-)'::seg;

-- intarray.
SELECT id, ia, icount(ia), sort(ia), sort(ia, 'desc'), sort_asc(ia), sort_desc(ia), uniq(sort(ia)), idx(ia, 4),
       subarray(ia, 2), subarray(ia, 2, 2), intset(id), ia + 99, ia + '{1,2}', ia - 4, ia - '{4,8}', ia | 3, ia | '{1,100}',
       ia & '{4,8,12}', # ia, ia # 8
FROM things WHERE id BETWEEN 1 AND 18 OR id IN (1002, 1004, 1005) ORDER BY id;

SELECT id, ia, qi, ia @@ qi, qi ~~ ia, ia && '{2,4}', ia @> '{4}', ia <@ '{0,2,4,6,8,10,12,14,16,18,20}',
       boolop(ia, qi), rboolop(qi, ia), _int_contains(ia, '{4}'), _int_contained(ia, '{4}'),
       _int_overlap(ia, '{4}'), _int_different(ia, '{4}'), _int_inter(ia, '{4,8}'), intarray_push_elem(ia, 1),
       intarray_push_array(ia, '{7}'), intarray_del_elem(ia, 4), intset_union_elem(ia, 5), intset_subtract(ia, '{4}')
FROM things WHERE id BETWEEN 1 AND 14 ORDER BY id;

SELECT '1&(2|3)'::query_int, '!1'::query_int, '  12  '::query_int;

--@ error XX000
SELECT querytree('1 & !(2 | !3)'::query_int);

--@ error 42725
SELECT querytree('!1');

SELECT sort(ia), count(*) FROM things WHERE id <= 300 GROUP BY 1 ORDER BY 2 DESC, 1 LIMIT 8;

--@ error 42601
SELECT '1 & '::query_int;

--@ error 42601
SELECT '1 | (2'::query_int;

--@ error 42601
SELECT 'a'::query_int;

--@ error 22023
SELECT sort('{3,1}'::int[], 'sideways');

SELECT icount('{1,NULL}'::int[]), '{{1,2},{3,4}}'::int[] & '{1}', sort('{}'::int[]), uniq('{}'::int[]);

--@ error 22004
SELECT sort('{1,NULL}'::int[]);

--@ error 22004
SELECT '{1,NULL}'::int[] & '{1}';

-- isn.
SELECT id, book, book::isbn, book::ean13, code, code::text, mag, mag::issn13, mag::ean13, score, score::ismn13, prod,
       prod::ean13, is_valid(book)
FROM things WHERE id BETWEEN 1 AND 12 OR id > 1001 ORDER BY id;

SELECT book, mag, score, prod FROM things WHERE id <= 300 ORDER BY book LIMIT 10;
SELECT code, count(*) FROM things WHERE id <= 300 GROUP BY code ORDER BY code DESC LIMIT 6;
SELECT substr(code::text, 1, 3), count(*), (array_agg(code ORDER BY code))[1] FROM things GROUP BY 1 ORDER BY 1 NULLS FIRST;
SELECT book = book::ean13, book < '9790000000001'::ean13, code > book::ean13, mag = '9771234567003'::ean13,
       book::isbn = book, book::isbn::isbn13 = book
FROM things WHERE id IN (1, 2, 1005) ORDER BY id;

SELECT isbn('9780393040029'), isbn13('0-393-04002-X'), ismn('979-0-060-11561-5'), ismn13('M-060-11561-5'),
       issn('1234-5679'), issn13('1234-5679'), upc('036000291452'), ean13('0036000291452'), isbn('978-1-4028-9462-6'),
       '1-4028-9462-7'::isbn13::text, '979-10-90636-07-1'::isbn, '0378-5955'::issn13;

SELECT isn_weak(true);
SELECT '978-0-393-04002-0'::isbn13, is_valid('978-0-393-04002-0'::isbn13), make_valid('978-0-393-04002-0'::isbn13),
       '978-0-393-04002-0!'::isbn13, '1234-5678'::issn, is_valid('1234-5678'::issn);
SELECT isn_weak(false), isn_weak(), current_setting('isn.weak');

--@ error 22P02
SELECT '978-0-393-04002-0'::isbn13;

--@ error 22P02
SELECT '1234'::isbn;

--@ error 22P02
SELECT '978-0-393-04002-9'::issn;

--@ error 22P02
SELECT '0123456789012'::isbn;

--@ error 22P02
SELECT 'ISBN 978-0-393-04002-9 extra'::isbn13;

--@ error 22P02
SELECT '9790123456785'::ean13::isbn;

--@ error 22003
SELECT '12345678901234567'::ean13;

--@ error 22P02
SELECT ean13('036000291452');

--@ error 22023
SET isn.weak = maybe;

-- earthdistance.
SELECT id, round(latitude(pos)::numeric, 6), round(longitude(pos)::numeric, 6), round(cube_dim(pos)),
       round(earth_distance(pos, ll_to_earth(51.5, -0.12))::numeric, 2), round(sec_to_gc(gc_to_sec(1000))::numeric, 6),
       round(gc_to_sec(earth_distance(pos, ll_to_earth(0, 0)))::numeric, 6)
FROM things WHERE id BETWEEN 1 AND 12 OR id > 1001 ORDER BY id;

SELECT round(earth()::numeric), round(geo_distance('(-0.12,51.5)', '(-74.0,40.7)')::numeric, 4),
       round(('(-0.12,51.5)'::point <@> '(-74.0,40.7)'::point)::numeric, 4), round(sec_to_gc(0)::numeric, 3),
       round(gc_to_sec(earth())::numeric, 3), round(gc_to_sec(2 * earth())::numeric, 3), sec_to_gc(-1),
       ll_to_earth(0, 0)::cube, round(cube_ur_coord(earth_box(ll_to_earth(0, 0), 1000), 2)::numeric, 3);

--@ error 23514
SELECT '(1,2)'::earth;

--@ error 23514
SELECT '(1,2,3)'::earth;

--@ error 23514
INSERT INTO things (id, pos) VALUES (5000, '(6378168,0,0),(6378169,0,0)');

-- Parameters.
--@ bind 2001 'a=>1, b=>"two words"' Top.Bound.x '{a.b,c}' '*.x' 'x & !y' '(1,2),(3,4)' '1 .. 5' '{3,1,2}' '1 & 2' 9780393040029 0036000291452 0378-5955 9790060115615 036000291452 '(0,0,6378168)'
INSERT INTO things VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
RETURNING id, h, path, paths, lq, tq, c, s::text, ia, qi::text, book::text, code::text, mag::text, score::text, prod::text, pos;

--@ binary
--@ bind 'b=>"two words"' Top.Bound '(2,3)' 2
SELECT id, h, path, c FROM things WHERE h @> $1::hstore AND path <@ $2::ltree AND c @> $3::cube AND ia @> ARRAY[$4::int];

--@ bind 'Top.*.Chess.*' 'chess & L1*'
SELECT id, path FROM things WHERE path ~ $1::lquery AND path @ $2::ltxtquery ORDER BY id;

--@ error 42601
--@ bind 'a..b'
SELECT $1::ltree;

--@ error 22P02
--@ bind 978-0-393-04002-0
SELECT $1::isbn13;

-- Casts.
SELECT h::text::hstore = h, path::text::ltree = path, ltree2text(path) = path::text, paths::text::ltree[] = paths,
       lq::text::lquery::text = lq::text, tq::text::ltxtquery::text = tq::text, c::text::cube = c, s::text::seg = s,
       ia::text::int[] = ia, qi::text::query_int::text = qi::text, book::text::isbn13 = book, pos::cube::earth = pos
FROM things WHERE id IN (1, 2, 3, 1002, 1004, 1005) ORDER BY id;

SELECT count(*) FILTER (WHERE h::text::hstore = h), count(*) FILTER (WHERE c::text::cube = c),
       count(*) FILTER (WHERE s::text::seg = s), count(*) FILTER (WHERE path::text::ltree = path),
       count(*) FILTER (WHERE code::text::ean13 = code), count(*) FILTER (WHERE pos::text::earth = pos)
FROM things;

SELECT castsource::regtype, casttarget::regtype, castfunc::regprocedure, castcontext
FROM pg_cast c JOIN pg_depend d ON d.classid = 'pg_cast'::regclass AND d.objid = c.oid AND d.deptype = 'e'
WHERE castsource::regtype::text IN ('hstore', 'text[]', 'isbn', 'isbn13', 'ean13') ORDER BY 1::text, 2::text;

-- COPY out, and in again in every format.
COPY (SELECT * FROM things WHERE id % 60 = 0 OR id IN (1001, 1002, 1004, 1005) ORDER BY id) TO STDOUT;
COPY (SELECT id, h, path, c, s, book FROM things WHERE id % 75 = 0 OR id IN (1002, 1004) ORDER BY id) TO STDOUT (FORMAT csv, HEADER);

--@ error 42883
COPY (SELECT id, s FROM things WHERE id = 1) TO STDOUT (FORMAT binary);

COPY (SELECT id, h, path, paths, lq, tq, c, ia, pos FROM things WHERE id IN (1, 1002, 1004)) TO STDOUT (FORMAT binary);

CREATE TABLE things_copy (LIKE things);
CREATE VIEW things_diff AS
    (SELECT 'missing' AS side, id, h, path, paths, lq::text, tq::text, c, s, ia, qi::text, book, code, mag, score, prod, pos::cube
     FROM things
     EXCEPT SELECT 'missing', id, h, path, paths, lq::text, tq::text, c, s, ia, qi::text, book, code, mag, score, prod, pos::cube
     FROM things_copy)
    UNION ALL
    (SELECT 'extra', id, h, path, paths, lq::text, tq::text, c, s, ia, qi::text, book, code, mag, score, prod, pos::cube
     FROM things_copy
     EXCEPT SELECT 'extra', id, h, path, paths, lq::text, tq::text, c, s, ia, qi::text, book, code, mag, score, prod, pos::cube
     FROM things);

COPY things TO '@RUN@/things.txt';
COPY things_copy FROM '@RUN@/things.txt';
SELECT side, id FROM things_diff ORDER BY side, id;
TRUNCATE things_copy;
COPY things TO '@RUN@/things.csv' (FORMAT csv, HEADER, NULL 'NULL');
COPY things_copy FROM '@RUN@/things.csv' (FORMAT csv, HEADER, NULL 'NULL');
SELECT side, id FROM things_diff ORDER BY side, id;
TRUNCATE things_copy;
COPY (SELECT id, h, path, paths, lq, tq, c, ia, pos FROM things) TO '@RUN@/things.bin' (FORMAT binary);

-- COPY FROM in binary looks up a binary input function for every column of
-- the table, even those it is not given.
--@ error 42883
COPY things_copy (id, h, path, paths, lq, tq, c, ia, pos) FROM '@RUN@/things.bin' (FORMAT binary);

CREATE TABLE things_bin (id int, h hstore, path ltree, paths ltree[], lq lquery, tq ltxtquery, c cube, ia int[], pos earth);
COPY things_bin FROM '@RUN@/things.bin' (FORMAT binary);
(SELECT id, h, path, paths, lq::text, tq::text, c, ia, pos::cube FROM things
 EXCEPT SELECT id, h, path, paths, lq::text, tq::text, c, ia, pos::cube FROM things_bin)
UNION ALL
(SELECT id, h, path, paths, lq::text, tq::text, c, ia, pos::cube FROM things_bin
 EXCEPT SELECT id, h, path, paths, lq::text, tq::text, c, ia, pos::cube FROM things)
ORDER BY id;
SELECT count(*), sum(length(h::text)), sum(nlevel(path)) FROM things_bin;

--@ error 42601
COPY things_copy (id, path) FROM STDIN;
6001	ok.path
6002	bad..path
\.

--@ error 22P02
COPY things_copy (id, book) FROM STDIN (FORMAT csv);
6003,978-0-393-04002-9
6004,978-0-393-04002-1
\.

-- Indexes: every operator class of every module, answers compared with a
-- sequential scan of the same queries.
SET max_parallel_maintenance_workers = 0;
CREATE INDEX things_h_gin ON things USING gin (h);
CREATE INDEX things_h_hash ON things USING hash (h);

-- The four hundred keys of row 1003 are too big for a B-tree entry.
--@ error 54000
CREATE INDEX things_h_btree ON things (h);
UPDATE things SET h = slice(h, ARRAY(SELECT 'key' || i FROM generate_series(1, 120) i)) WHERE id = 1003;
SELECT id, array_length(akeys(h), 1), length(h::text), h -> 'key120' = repeat('v', 120) FROM things WHERE id = 1003;
CREATE INDEX things_h_btree ON things (h);
CREATE INDEX things_path_gist ON things USING gist (path gist_ltree_ops(siglen = 16));
CREATE INDEX things_paths_gist ON things USING gist (paths gist__ltree_ops(siglen = 32));
CREATE INDEX things_path_btree ON things (path);
CREATE INDEX things_path_hash ON things USING hash (path);
CREATE INDEX things_c_gist ON things USING gist (c);
CREATE INDEX things_c_btree ON things (c);
CREATE INDEX things_s_gist ON things USING gist (s);
CREATE INDEX things_s_btree ON things (s);
CREATE INDEX things_ia_gin ON things USING gin (ia gin__int_ops);
CREATE INDEX things_book_btree ON things (book);
CREATE INDEX things_book_hash ON things USING hash (book);
CREATE INDEX things_code_btree ON things (code);
CREATE INDEX things_mag_hash ON things USING hash (mag);
CREATE INDEX things_score_btree ON things (score);
CREATE INDEX things_prod_hash ON things USING hash (prod);
CREATE INDEX things_pos_gist ON things USING gist (pos);

--@ error 22023
CREATE INDEX things_bad ON things USING gist (ia gist__int_ops(numranges = 0));

--@ error 42704
CREATE INDEX things_bad ON things USING gin (s);

ANALYZE things;

SELECT indexrelid::regclass, indclass::regclass[]::text, pg_get_indexdef(indexrelid)
FROM pg_index WHERE indrelid = 'things'::regclass ORDER BY 1::text;

CREATE TABLE answers (q text, id int);
CREATE VIEW questions AS
          SELECT 'h@>' AS q, id FROM things WHERE h @> 'grp=>g1, k2=>2'
UNION ALL SELECT 'h?', id FROM things WHERE h ? 'new'
UNION ALL SELECT 'h?|', id FROM things WHERE h ?| ARRAY['k4', 'nul']
UNION ALL SELECT 'h?&', id FROM things WHERE h ?& ARRAY['k0', 'grp']
UNION ALL SELECT 'h=', id FROM things WHERE h = 'id=>16, k1=>2, name=>"x y", grp=>g1'
UNION ALL SELECT 'p@>', id FROM things WHERE path <@ 'Top.Arts.Pottery'
UNION ALL SELECT 'p<@', id FROM things WHERE path @> 'Top.Hobbies.Physics.L5.n55'
UNION ALL SELECT 'p~', id FROM things WHERE path ~ '*.Chess.L4|L7.*'
UNION ALL SELECT 'p@', id FROM things WHERE path @ 'Physics & n2*'
UNION ALL SELECT 'p?', id FROM things WHERE path ? ARRAY['*.n10'::lquery, 'Top.Hobbies.*{2}']
UNION ALL SELECT 'p=', id FROM things WHERE path = 'Top.Science.Astronomy.n12'
UNION ALL SELECT 'ps@>', id FROM things WHERE paths @> 'Top.Hobbies.Ball_games.L3.n63'
UNION ALL SELECT 'ps<@', id FROM things WHERE paths <@ 'Tag.t2'
UNION ALL SELECT 'ps~', id FROM things WHERE paths ~ 'Tag.t3'
UNION ALL SELECT 'ps@', id FROM things WHERE paths @ 'Music & L5'
UNION ALL SELECT 'ps?', id FROM things WHERE paths ? ARRAY['Top.Arts'::lquery]
UNION ALL SELECT 'c&&', id FROM things WHERE c && '(2,2),(4,4)'
UNION ALL SELECT 'c@>', id FROM things WHERE c @> '(5,5)'
UNION ALL SELECT 'c<@', id FROM things WHERE c <@ '(0,0,0),(8,8,8)'
UNION ALL SELECT 'c=', id FROM things WHERE c = '(3,1),(6,2.5)'
UNION ALL SELECT 's&&', id FROM things WHERE s && '10 .. 12'
UNION ALL SELECT 's@>', id FROM things WHERE s @> '15'
UNION ALL SELECT 's<@', id FROM things WHERE s <@ '0 .. 5'
UNION ALL SELECT 's<<', id FROM things WHERE s << '1'
UNION ALL SELECT 's>>', id FROM things WHERE s >> '35'
UNION ALL SELECT 's&<', id FROM things WHERE s &< '2'
UNION ALL SELECT 's&>', id FROM things WHERE s &> '38'
UNION ALL SELECT 'i&&', id FROM things WHERE ia && '{7,49}'
UNION ALL SELECT 'i@>', id FROM things WHERE ia @> '{12,24}'
UNION ALL SELECT 'i<@', id FROM things WHERE ia <@ '{0,10,20,30,40}'
UNION ALL SELECT 'i@@', id FROM things WHERE ia @@ '(3 | 9) & !27'
UNION ALL SELECT 'i=', id FROM things WHERE ia = '{9,18,27}'
UNION ALL SELECT 'book', id FROM things WHERE book = '978-0-393-04002-9'
UNION ALL SELECT 'code', id FROM things WHERE code BETWEEN ean('760000000000')::ean13 AND ean('880000000000')::ean13
UNION ALL SELECT 'mag', id FROM things WHERE mag = '0378-5955'
UNION ALL SELECT 'score', id FROM things WHERE score < ean('979005000000')::ismn
UNION ALL SELECT 'prod', id FROM things WHERE prod = '036000291452'
UNION ALL SELECT 'pos', id FROM things WHERE earth_box(ll_to_earth(10, 20), 2000000) @> pos
                                           AND earth_distance(ll_to_earth(10, 20), pos) < 2000000;

CREATE FUNCTION check_answers() RETURNS TABLE (side text, q text, id int) LANGUAGE sql
BEGIN ATOMIC
    (SELECT 'index only', a.q, a.id FROM answers a EXCEPT SELECT 'index only', s.q, s.id FROM questions s)
    UNION ALL
    (SELECT 'seqscan only', s.q, s.id FROM questions s EXCEPT SELECT 'seqscan only', a.q, a.id FROM answers a)
    ORDER BY 1, 2, 3;
END;

SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM things WHERE h @> 'grp=>g1, k2=>2';
EXPLAIN (COSTS OFF) SELECT id FROM things WHERE path ~ '*.Chess.L4|L7.*';
EXPLAIN (COSTS OFF) SELECT id FROM things WHERE paths @ 'Music & L5';
EXPLAIN (COSTS OFF) SELECT id FROM things WHERE c && '(2,2),(4,4)';
EXPLAIN (COSTS OFF) SELECT id FROM things WHERE s && '10 .. 12';
EXPLAIN (COSTS OFF) SELECT id FROM things WHERE ia @@ '(3 | 9) & !27';
EXPLAIN (COSTS OFF) SELECT id FROM things WHERE mag = '0378-5955';
EXPLAIN (COSTS OFF) SELECT id FROM things WHERE earth_box(ll_to_earth(10, 20), 2000000) @> pos;
INSERT INTO answers SELECT * FROM questions ORDER BY q, id;
SELECT q, count(*), array_agg(id ORDER BY id) FROM answers GROUP BY q ORDER BY q;
RESET enable_seqscan;
SET enable_indexscan = off;
SET enable_bitmapscan = off;
SELECT * FROM check_answers();
RESET enable_indexscan;
RESET enable_bitmapscan;

-- The GiST classes of hstore and intarray in place of their GIN classes.
DROP INDEX things_h_gin;
DROP INDEX things_ia_gin;
CREATE INDEX things_h_gist ON things USING gist (h gist_hstore_ops(siglen = 64));
-- Small ranges cannot hold row 1003's five hundred elements.
--@ error 54000
CREATE INDEX things_ia_gist ON things USING gist (ia gist__int_ops(numranges = 100));
CREATE INDEX things_ia_gist ON things USING gist (ia gist__int_ops(numranges = 252));
SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM things WHERE h @> 'grp=>g1, k2=>2';
EXPLAIN (COSTS OFF) SELECT id FROM things WHERE h ?| ARRAY['k4', 'nul'];
EXPLAIN (COSTS OFF) SELECT id FROM things WHERE ia && '{7,49}';
EXPLAIN (COSTS OFF) SELECT id FROM things WHERE ia @@ '(3 | 9) & !27';
TRUNCATE answers;
INSERT INTO answers SELECT * FROM questions ORDER BY q, id;
RESET enable_seqscan;
SET enable_indexscan = off;
SET enable_bitmapscan = off;
SELECT * FROM check_answers();
RESET enable_indexscan;
RESET enable_bitmapscan;

-- And intarray's big signatures.
DROP INDEX things_ia_gist;
CREATE INDEX things_ia_gistbig ON things USING gist (ia gist__intbig_ops(siglen = 64));
SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM things WHERE ia @> '{12,24}';
TRUNCATE answers;
INSERT INTO answers SELECT * FROM questions ORDER BY q, id;
RESET enable_seqscan;
SET enable_indexscan = off;
SET enable_bitmapscan = off;
SELECT * FROM check_answers();
RESET enable_indexscan;
RESET enable_bitmapscan;

-- Nearest neighbours by cube distance, on cubes and on the earth.
SET enable_seqscan = off;
SET enable_bitmapscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM things ORDER BY c <-> '(4,4)', id LIMIT 10;
SELECT id, c, round((c <-> '(4,4)')::numeric, 6) FROM things ORDER BY c <-> '(4,4)', id LIMIT 10;
SELECT id, c, c <#> '(4,4)' FROM things ORDER BY c <#> '(4,4)', id LIMIT 10;
SELECT id, c, c <=> '(4,4)' FROM things ORDER BY c <=> '(4,4)', id LIMIT 10;
SELECT id, c, c ~> 1 FROM things ORDER BY c ~> 1, id LIMIT 8;
SELECT id, c, c ~> -2 FROM things ORDER BY c ~> -2, id LIMIT 8;
SELECT id, round(earth_distance(pos, ll_to_earth(48.85, 2.35))::numeric, 1)
FROM things ORDER BY pos <-> ll_to_earth(48.85, 2.35), id LIMIT 8;
SELECT path FROM things WHERE path <@ 'Top.Science' ORDER BY path LIMIT 6;
SELECT h FROM things WHERE h #># 'id=>299' ORDER BY h LIMIT 4;
SELECT s FROM things WHERE s > '30' ORDER BY s LIMIT 6;
SELECT book FROM things WHERE book > ean('978500000000')::isbn13 ORDER BY book LIMIT 4;
RESET enable_bitmapscan;
RESET enable_seqscan;

SELECT id, c, round((c <-> '(4,4)')::numeric, 6) FROM things ORDER BY c <-> '(4,4)', id LIMIT 10;
SELECT id, round(earth_distance(pos, ll_to_earth(48.85, 2.35))::numeric, 1)
FROM things ORDER BY pos <-> ll_to_earth(48.85, 2.35), id LIMIT 8;

-- Change values in place; the indexes follow.
UPDATE things SET h = h || 'k2=>2, grp=>g1', path = 'Moved' || subpath(path, 1), paths = paths || 'Tag.t9'::ltree,
       c = cube_enlarge(c, 1, 2), s = (seg_lower(s) - 1 || ' .. ' || seg_upper(s) + 1)::seg, ia = ia + 49,
       code = make_valid(code), pos = ll_to_earth(10, 20 + id % 3)
WHERE id % 10 = 4 AND id < 300;

SELECT id, h, path, paths, c, s, ia, pos FROM things WHERE id % 10 = 4 AND id < 60 ORDER BY id;
SET enable_seqscan = off;
TRUNCATE answers;
INSERT INTO answers SELECT * FROM questions ORDER BY q, id;
SELECT q, count(*) FROM answers GROUP BY q ORDER BY q;
SELECT id FROM things WHERE path <@ 'Moved' ORDER BY id;
SELECT id, c FROM things ORDER BY c <-> '(4,4)', id LIMIT 10;
RESET enable_seqscan;
SET enable_indexscan = off;
SET enable_bitmapscan = off;
SELECT * FROM check_answers();
RESET enable_indexscan;
RESET enable_bitmapscan;

DELETE FROM things WHERE id % 25 = 0 RETURNING id, path, c;
VACUUM things;

-- Moving relocatable extensions, then dropping them.
CREATE SCHEMA geo;
ALTER EXTENSION cube SET SCHEMA geo;
SELECT extname, extnamespace::regnamespace FROM pg_extension ORDER BY 1;
SELECT format_type(atttypid, atttypmod) FROM pg_attribute WHERE attrelid = 'things'::regclass AND attname IN ('c', 'pos') ORDER BY attnum;
--@ error 42883
SELECT cube(1);
SELECT geo.cube(1), round(earth_distance(ll_to_earth(0, 0), ll_to_earth(0, 1))::numeric, 3);
ALTER EXTENSION cube SET SCHEMA public;

ALTER EXTENSION hstore SET SCHEMA geo;
--@ error 42883
SELECT id, h -> 'name' FROM things WHERE h @> 'grp=>g1, k2=>2' ORDER BY id LIMIT 5;
SELECT id, h OPERATOR(geo.->) 'name' FROM things WHERE h OPERATOR(geo.@>) 'grp=>g1, k2=>2' ORDER BY id LIMIT 5;
ALTER EXTENSION hstore SET SCHEMA public;

--@ error 2BP01
DROP EXTENSION cube;

--@ error 2BP01
DROP EXTENSION seg RESTRICT;

--@ error 2BP01
DROP EXTENSION isn;

--@ error 2BP01
DROP EXTENSION hstore;

CREATE TABLE side_effects (id int, l ltree, ia int[], v text GENERATED ALWAYS AS (ltree2text(l)) STORED);
INSERT INTO side_effects (id, l, ia) VALUES (1, 'a.b', '{1,2}');
CREATE VIEW side_view AS SELECT id, nlevel(l) AS n, icount(ia) AS k FROM side_effects;
SELECT * FROM side_view;

-- PostgreSQL 19.0 fails to drop an extension by CASCADE when it has to
-- open a GiST index, not yet in the backend's relation cache, that uses an
-- operator class of the extension with an options function: the function is
-- gone by the time the index is opened to be dropped.  A new session shows
-- it every time; the main session, which has used the indexes, would not.
CREATE TABLE fresh_ia (a int[]);
CREATE INDEX fresh_ia_gist ON fresh_ia USING gist (a gist__intbig_ops);
--@ session fresh
--@ error 22023
DROP EXTENSION intarray CASCADE;
--@ error 22023
DROP EXTENSION ltree CASCADE;
--@ disconnect fresh
--@ session main

BEGIN;
DROP INDEX things_path_gist, things_paths_gist;
DROP EXTENSION ltree CASCADE;
SELECT relname FROM pg_class WHERE relname IN ('side_view', 'things_path_gist', 'things_paths_gist', 'things_path_btree', 'things_path_hash') ORDER BY 1;
SELECT attname FROM pg_attribute WHERE attrelid = 'side_effects'::regclass AND attnum > 0 AND NOT attisdropped ORDER BY attnum;
SELECT attname FROM pg_attribute WHERE attrelid = 'things'::regclass AND attnum > 0 AND NOT attisdropped ORDER BY attnum;
ROLLBACK;

DROP INDEX things_ia_gistbig, fresh_ia_gist;
DROP TABLE fresh_ia;
DROP EXTENSION intarray CASCADE;
SELECT relname FROM pg_class WHERE relname LIKE 'things_ia%' OR relname = 'side_view' ORDER BY 1;
SELECT attname FROM pg_attribute WHERE attrelid = 'things'::regclass AND attnum > 0 AND NOT attisdropped ORDER BY attnum;
SELECT '{3,1,2}'::int[] && '{2}', '{1,2}'::int[] @> '{2}';
--@ error 42883
SELECT '{1,2}'::int[] - 1;
--@ error 42704
SELECT '1'::query_int;
DROP TABLE side_effects;
SELECT extname, kind, count(*) FROM ext_members GROUP BY 1, 2 ORDER BY 1, 2;

SELECT count(*), count(h), count(DISTINCT path), count(DISTINCT c), count(DISTINCT s), sum(nlevel(path)) FROM things;

-- GiST pages depend on random tie-breaks during the build, and index sizes
-- are compared after the test: rebuild every GiST index last.
REINDEX INDEX things_h_gist;
REINDEX INDEX things_path_gist;
REINDEX INDEX things_paths_gist;
REINDEX INDEX things_c_gist;
REINDEX INDEX things_s_gist;
REINDEX INDEX things_pos_gist;
