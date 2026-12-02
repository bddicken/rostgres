-- User-defined types, operators, operator classes, aggregates and casts,
-- written in SQL and PL/pgSQL only.
--
-- A package registry.  Versions are a composite type with an ordering of
-- their own (semantic versioning: a pre-release sorts before its release,
-- and an empty pre-release tag is no tag), given to the planner as a btree
-- and a hash operator class.  The ordering is then used everywhere an
-- ordering is used: ORDER BY, indexes, DISTINCT, GROUP BY, joins, min/max,
-- a unique constraint, range and hash partitioning, a range type and its
-- multirange.  Enums, domains and casts describe the releases; aggregates
-- of every kind summarise them; collations and a text search configuration
-- index their names and descriptions.  Dependencies are checked by dropping
-- things that others use.  Everything that survives is left for pg_dump.

CREATE SCHEMA ext;
CREATE SCHEMA alt;
SET search_path = ext, public;

-- What depends on an object, as pg_describe_object says it.
CREATE FUNCTION public.dependents(cls regclass, obj oid)
RETURNS TABLE (dependent text, deptype "char")
LANGUAGE sql STABLE AS $$
    SELECT pg_describe_object(classid, objid, objsubid), deptype
    FROM pg_depend WHERE refclassid = cls AND refobjid = obj
$$;

------------------------------------------------------------------------------
-- 1. A composite type and an ordering of its own.
------------------------------------------------------------------------------

CREATE TYPE semver AS (major int, minor int, patch int, pre text);

CREATE FUNCTION semver(text) RETURNS semver
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
RETURN ROW(split_part(split_part($1, '-', 1), '.', 1)::int,
           split_part(split_part($1, '-', 1), '.', 2)::int,
           split_part(split_part($1, '-', 1), '.', 3)::int,
           nullif(substr($1, length(split_part($1, '-', 1)) + 2), ''))::semver;

CREATE FUNCTION semver_text(v semver) RETURNS text
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
RETURN format('%s.%s.%s', (v).major, (v).minor, (v).patch)
       || coalesce('-' || nullif((v).pre, ''), '');

-- Numbers first, then a tagged version before an untagged one, then tags
-- as text.  NULL and '' are both "no tag".
CREATE FUNCTION semver_cmp(a semver, b semver) RETURNS int
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
RETURN CASE
    WHEN (a).major <> (b).major THEN sign((a).major - (b).major)::int
    WHEN (a).minor <> (b).minor THEN sign((a).minor - (b).minor)::int
    WHEN (a).patch <> (b).patch THEN sign((a).patch - (b).patch)::int
    WHEN coalesce((a).pre, '') = coalesce((b).pre, '') THEN 0
    WHEN coalesce((a).pre, '') = '' THEN 1
    WHEN coalesce((b).pre, '') = '' THEN -1
    WHEN (a).pre < (b).pre THEN -1
    ELSE 1 END;

SELECT x, semver(x), semver_text(semver(x)), semver_cmp(semver(x), semver('1.0.0'))
FROM unnest(ARRAY['0.9.12', '1.0.0-rc1', '1.0.0-beta', '1.0.0', '1.0.1', '10.0.0']) x
ORDER BY 4, 1;

-- The operator functions are PL/pgSQL, so that the planner cannot inline
-- them into expressions no index knows.
CREATE FUNCTION semver_lt(a semver, b semver) RETURNS bool LANGUAGE plpgsql
IMMUTABLE STRICT PARALLEL SAFE AS $$ BEGIN RETURN semver_cmp(a, b) < 0; END $$;
CREATE FUNCTION semver_le(a semver, b semver) RETURNS bool LANGUAGE plpgsql
IMMUTABLE STRICT PARALLEL SAFE AS $$ BEGIN RETURN semver_cmp(a, b) <= 0; END $$;
CREATE FUNCTION semver_eq(a semver, b semver) RETURNS bool LANGUAGE plpgsql
IMMUTABLE STRICT PARALLEL SAFE AS $$ BEGIN RETURN semver_cmp(a, b) = 0; END $$;
CREATE FUNCTION semver_ne(a semver, b semver) RETURNS bool LANGUAGE plpgsql
IMMUTABLE STRICT PARALLEL SAFE AS $$ BEGIN RETURN semver_cmp(a, b) <> 0; END $$;
CREATE FUNCTION semver_ge(a semver, b semver) RETURNS bool LANGUAGE plpgsql
IMMUTABLE STRICT PARALLEL SAFE AS $$ BEGIN RETURN semver_cmp(a, b) >= 0; END $$;
CREATE FUNCTION semver_gt(a semver, b semver) RETURNS bool LANGUAGE plpgsql
IMMUTABLE STRICT PARALLEL SAFE AS $$ BEGIN RETURN semver_cmp(a, b) > 0; END $$;

-- The first operator names its commutator and negator before they exist:
-- they are made as shells, with no function, and cannot be used yet.
CREATE OPERATOR < (LEFTARG = semver, RIGHTARG = semver, FUNCTION = semver_lt,
    COMMUTATOR = >, NEGATOR = >=, RESTRICT = scalarltsel, JOIN = scalarltjoinsel);
SELECT oprname, oprkind, oprleft::regtype, oprright::regtype, oprresult::regtype,
       oprcode, oprcom::regoperator, oprnegate::regoperator
FROM pg_operator WHERE oprleft = 'semver'::regtype ORDER BY oid;
--@ error 42883
SELECT semver('1.0.0') > semver('0.1.0');

CREATE OPERATOR > (LEFTARG = semver, RIGHTARG = semver, PROCEDURE = semver_gt,
    COMMUTATOR = <, NEGATOR = <=, RESTRICT = scalargtsel, JOIN = scalargtjoinsel);
CREATE OPERATOR >= (LEFTARG = semver, RIGHTARG = semver, FUNCTION = semver_ge,
    COMMUTATOR = <=, NEGATOR = <, RESTRICT = scalargesel, JOIN = scalargejoinsel);
CREATE OPERATOR <= (LEFTARG = semver, RIGHTARG = semver, FUNCTION = semver_le,
    COMMUTATOR = >=, NEGATOR = >, RESTRICT = scalarlesel, JOIN = scalarlejoinsel);
CREATE OPERATOR = (LEFTARG = semver, RIGHTARG = semver, FUNCTION = semver_eq,
    COMMUTATOR = =, NEGATOR = <>, RESTRICT = eqsel, JOIN = eqjoinsel,
    HASHES, MERGES);
CREATE OPERATOR <> (LEFTARG = semver, RIGHTARG = semver, FUNCTION = semver_ne,
    COMMUTATOR = <>, NEGATOR = =, RESTRICT = neqsel, JOIN = neqjoinsel);
SELECT oprname, oprcode, oprcom::regoperator, oprnegate::regoperator,
       oprcanmerge, oprcanhash, oprrest, oprjoin
FROM pg_operator WHERE oprleft = 'semver'::regtype ORDER BY oid;
--@ error 42723
CREATE OPERATOR < (LEFTARG = semver, RIGHTARG = semver, FUNCTION = semver_lt);

-- The ordering as a btree class in a family of its own, the default for
-- the type: it takes precedence over the generic record_ops.  And a hash
-- class: equal versions must hash alike, so the hash is taken of the
-- canonical text form.
CREATE OPERATOR FAMILY semver_fam USING btree;
CREATE OPERATOR CLASS semver_ops DEFAULT FOR TYPE semver USING btree FAMILY semver_fam AS
    OPERATOR 1 <, OPERATOR 2 <=, OPERATOR 3 =, OPERATOR 4 >=, OPERATOR 5 >,
    FUNCTION 1 semver_cmp(semver, semver);
CREATE FUNCTION semver_hash(semver) RETURNS int
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE RETURN hashtext(semver_text($1));
CREATE FUNCTION semver_hash_extended(semver, bigint) RETURNS bigint
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE RETURN hashtextextended(semver_text($1), $2);
--@ error 42P17
CREATE OPERATOR CLASS semver_bad_hash_ops FOR TYPE semver USING hash AS
    OPERATOR 1 =, FUNCTION 1 semver_cmp(semver, semver);
CREATE OPERATOR CLASS semver_hash_ops DEFAULT FOR TYPE semver USING hash AS
    OPERATOR 1 =,
    FUNCTION 1 semver_hash(semver),
    FUNCTION 2 semver_hash_extended(semver, bigint);
SELECT am.amname, f.opfname, c.opcname, c.opcdefault, c.opcintype::regtype
FROM pg_opclass c JOIN pg_am am ON am.oid = c.opcmethod
     JOIN pg_opfamily f ON f.oid = c.opcfamily
WHERE c.opcintype = 'semver'::regtype ORDER BY 1, 3;
SELECT am.amname, 'operator' AS member, amopstrategy AS num, amopopr::regoperator::text AS what
FROM pg_amop JOIN pg_am am ON am.oid = amopmethod WHERE amoplefttype = 'semver'::regtype
UNION ALL
SELECT am.amname, 'function', amprocnum, amproc::regprocedure::text
FROM pg_amproc JOIN pg_opfamily f ON f.oid = amprocfamily JOIN pg_am am ON am.oid = f.opfmethod
WHERE amproclefttype = 'semver'::regtype
ORDER BY 1, 2 DESC, 3;

------------------------------------------------------------------------------
-- 2. Releases, in the new order.
------------------------------------------------------------------------------

CREATE TYPE release_stage AS ENUM ('alpha', 'beta', 'rc', 'ga');
ALTER TYPE release_stage ADD VALUE 'eol' AFTER 'ga';
ALTER TYPE release_stage ADD VALUE 'dev' BEFORE 'alpha';
ALTER TYPE release_stage RENAME VALUE 'ga' TO 'stable';
--@ error 42710
ALTER TYPE release_stage ADD VALUE 'beta';
SELECT enumlabel, enumsortorder, enum_range(NULL::release_stage),
       enum_range('beta'::release_stage, 'stable')
FROM pg_enum WHERE enumtypid = 'release_stage'::regtype ORDER BY enumsortorder;

CREATE TABLE releases (
    id        int PRIMARY KEY,
    pkg       text NOT NULL,
    v         semver NOT NULL,
    stage     release_stage NOT NULL,
    downloads int,
    size_kb   int NOT NULL,
    UNIQUE (pkg, v)
);
INSERT INTO releases
SELECT g, (ARRAY['anvil', 'bellows', 'crucible', 'dross'])[g % 4 + 1],
       ROW(n / 25, (n / 5) % 5, n % 5,
           CASE WHEN n % 7 = 3 THEN 'rc1' WHEN n % 7 = 5 THEN 'beta'
                WHEN n % 11 = 0 THEN '' END)::semver,
       CASE WHEN n % 7 = 3 THEN 'rc' WHEN n % 7 = 5 THEN 'beta'
            WHEN n < 25 THEN 'eol' ELSE 'stable' END::release_stage,
       CASE WHEN g % 17 = 0 THEN NULL ELSE (g * 37) % 1000 END,
       100 + (g * 13) % 400
FROM generate_series(0, 399) g, LATERAL (SELECT g / 4 AS n) s;
ANALYZE releases;
SELECT count(*), count(DISTINCT v), count(downloads), sum(downloads), sum(size_kb)
FROM releases;

-- The new order, against the order of the fields.
SELECT semver_text(v), v FROM releases
WHERE pkg = 'anvil' AND (v).major = 1 AND (v).minor < 2 ORDER BY v;
SELECT semver_text(v), v FROM releases
WHERE pkg = 'anvil' AND (v).major = 1 AND (v).minor < 2
ORDER BY (v).major, (v).minor, (v).patch, (v).pre;
SELECT semver_text(v) FROM releases
WHERE pkg = 'bellows' AND (v).major = 2 AND (v).minor = 4 ORDER BY v USING >;
--@ error 42809
SELECT v FROM releases ORDER BY v USING <>;

-- '' and NULL tags are the same version: DISTINCT, GROUP BY and the unique
-- constraint all say so.
SELECT DISTINCT v FROM (VALUES (semver('3.1.4')), (ROW(3, 1, 4, '')::semver),
                               (semver('3.1.4-rc1'))) t(v) ORDER BY v;
SELECT (v).major, count(*), count(DISTINCT v), sum(downloads)
FROM releases GROUP BY (v).major ORDER BY 1;
--@ error 23505
INSERT INTO releases VALUES (400, 'anvil', ROW(1, 4, 4, ''), 'stable', 0, 1);
-- An unknown literal goes through the record input function.
--@ error 22P02
INSERT INTO releases VALUES (400, 'anvil', '1.4.5', 'stable', 0, 1);
INSERT INTO releases VALUES (400, 'anvil', '(4,0,0,"rc2")', 'rc', 0, 1),
                            (401, 'anvil', '(4,0,0,)', 'stable', 5, 2);

-- An index with the default class.  The commutator lets the planner put
-- the column on the left, the negator turns NOT (a < b) into a >= b.
CREATE INDEX releases_v ON releases (v);
SET enable_seqscan = off;
SET enable_bitmapscan = off;
EXPLAIN SELECT id FROM releases WHERE semver('2.0.0') > v;
EXPLAIN SELECT id FROM releases WHERE NOT (v < semver('3.4.0'));
SELECT id, semver_text(v) FROM releases WHERE NOT (v < semver('3.4.3')) ORDER BY v, id;

-- Cross-type members of the family: a version against its text form.
CREATE FUNCTION semver_cmp_text(a semver, b text) RETURNS int
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE RETURN semver_cmp(a, semver(b));
CREATE FUNCTION semver_lt_text(a semver, b text) RETURNS bool LANGUAGE plpgsql
IMMUTABLE STRICT AS $$ BEGIN RETURN semver_cmp_text(a, b) < 0; END $$;
CREATE OPERATOR < (LEFTARG = semver, RIGHTARG = text, FUNCTION = semver_lt_text,
    RESTRICT = scalarltsel);
ALTER OPERATOR FAMILY semver_fam USING btree ADD
    OPERATOR 1 < (semver, text),
    FUNCTION 1 (semver, text) semver_cmp_text(semver, text);
-- The family is incomplete, and amvalidate says how.
SELECT amvalidate(oid) FROM pg_opclass WHERE opcname = 'semver_ops';
EXPLAIN SELECT id FROM releases WHERE v < '0.1.0'::text;
SELECT id, semver_text(v) FROM releases WHERE v < '0.1.0'::text ORDER BY v, id;
ALTER OPERATOR FAMILY semver_fam USING btree DROP OPERATOR 1 (semver, text);
EXPLAIN SELECT id FROM releases WHERE v < '0.1.0'::text;
--@ error 42704
ALTER OPERATOR FAMILY semver_fam USING btree DROP OPERATOR 4 (semver, text);

-- min/max through an aggregate with a sort operator: the planner reads
-- the end of an index instead of aggregating.  Not for a row type, though,
-- where IS NOT NULL would mean something else.
CREATE FUNCTION semver_larger(a semver, b semver) RETURNS semver
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
RETURN CASE WHEN semver_cmp(a, b) >= 0 THEN a ELSE b END;
CREATE AGGREGATE newest(semver) (SFUNC = semver_larger, STYPE = semver, SORTOP = >);
CREATE AGGREGATE biggest(int) (SFUNC = int4larger, STYPE = int, SORTOP = >);
CREATE INDEX releases_size ON releases (size_kb);
EXPLAIN (COSTS OFF) SELECT newest(v) FROM releases;
EXPLAIN (COSTS OFF) SELECT biggest(size_kb) FROM releases;
SELECT biggest(size_kb), biggest(size_kb) FILTER (WHERE size_kb < 300) FROM releases;
SELECT semver_text(newest(v)) FROM releases;
SELECT pkg, semver_text(newest(v)), semver_text(newest(v) FILTER (WHERE stage = 'stable'))
FROM releases GROUP BY pkg ORDER BY pkg;
RESET enable_seqscan;
RESET enable_bitmapscan;

-- Joins on the new equality: a merge join, then a hash join.
CREATE TABLE advisories (
    id int PRIMARY KEY, pkg text NOT NULL, fixed_in semver NOT NULL, note text);
INSERT INTO advisories
SELECT g, (ARRAY['anvil', 'bellows', 'crucible', 'dross'])[g % 4 + 1],
       ROW(g % 4, g % 5, (g * 3) % 5, CASE WHEN g % 6 = 0 THEN '' END)::semver,
       'advisory ' || g
FROM generate_series(1, 30) g;
ANALYZE advisories;
SET enable_hashjoin = off;
SET enable_nestloop = off;
EXPLAIN (COSTS OFF)
SELECT a.id, r.id FROM advisories a JOIN releases r ON r.v = a.fixed_in AND r.pkg = a.pkg;
SELECT a.id, r.id, semver_text(r.v) FROM advisories a
JOIN releases r ON r.v = a.fixed_in AND r.pkg = a.pkg ORDER BY a.id, r.id;
RESET enable_hashjoin;
SET enable_mergejoin = off;
EXPLAIN (COSTS OFF)
SELECT a.id, r.id FROM advisories a JOIN releases r ON r.v = a.fixed_in AND r.pkg = a.pkg;
SELECT count(*), sum(a.id * r.id) FROM advisories a
JOIN releases r ON r.v = a.fixed_in AND r.pkg = a.pkg;
-- Grouping by hashing.
SET enable_sort = off;
EXPLAIN (COSTS OFF) SELECT fixed_in, count(*) FROM advisories GROUP BY fixed_in;
--@ unordered
SELECT semver_text(fixed_in), count(*) FROM advisories GROUP BY fixed_in;
RESET enable_sort;
RESET enable_mergejoin;
RESET enable_nestloop;

------------------------------------------------------------------------------
-- 3. Partitioning by the new classes; a hash index.
------------------------------------------------------------------------------

CREATE TABLE release_lines (pkg text, v semver, note text) PARTITION BY RANGE (v);
CREATE TABLE release_lines_0 PARTITION OF release_lines
    FOR VALUES FROM ('(0,0,0,)') TO ('(1,0,0,)');
CREATE TABLE release_lines_1 PARTITION OF release_lines
    FOR VALUES FROM ('(1,0,0,)') TO ('(2,0,0,)');
CREATE TABLE release_lines_rest PARTITION OF release_lines DEFAULT;
--@ error 42P17
CREATE TABLE release_lines_bad PARTITION OF release_lines
    FOR VALUES FROM ('(1,5,0,)') TO ('(1,9,0,)');
-- A pre-release of 1.0.0 belongs to the zero line.
INSERT INTO release_lines VALUES
    ('anvil', semver('0.9.9'), 'last zero'), ('anvil', semver('1.0.0-rc1'), 'pre-release of one'),
    ('anvil', semver('1.0.0'), 'one'), ('anvil', semver('2.0.0-beta'), 'pre-release of two'),
    ('anvil', semver('2.0.0'), 'two');
SELECT tableoid::regclass, semver_text(v), note FROM release_lines ORDER BY v;
EXPLAIN (COSTS OFF) SELECT note FROM release_lines WHERE v = semver('1.3.0');

CREATE TABLE downloads (v semver, day int, n int) PARTITION BY HASH (v);
CREATE TABLE downloads_0 PARTITION OF downloads FOR VALUES WITH (MODULUS 3, REMAINDER 0);
CREATE TABLE downloads_1 PARTITION OF downloads FOR VALUES WITH (MODULUS 3, REMAINDER 1);
CREATE TABLE downloads_2 PARTITION OF downloads FOR VALUES WITH (MODULUS 3, REMAINDER 2);
INSERT INTO downloads SELECT v, d, (id * d) % 50 FROM releases, generate_series(1, 3) d
WHERE pkg = 'dross';
SELECT tableoid::regclass, count(*), count(DISTINCT v), sum(n) FROM downloads
GROUP BY 1 ORDER BY 1;
-- '' and NULL tags land in the same partition.
SELECT tableoid::regclass,
       satisfies_hash_partition('downloads'::regclass, 3, 2, ROW(2, 0, 0, '')::semver),
       satisfies_hash_partition('downloads'::regclass, 3, 2, ROW(2, 0, 0, NULL)::semver),
       satisfies_hash_partition('downloads'::regclass, 3, 2, ROW(2, 0, 0, 'rc1')::semver)
FROM downloads WHERE v = semver('2.0.0') LIMIT 1;
CREATE INDEX downloads_v ON downloads USING hash (v);
SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT day, n FROM downloads WHERE v = semver('2.0.0');
SELECT day, n FROM downloads WHERE v = ROW(2, 0, 0, '')::semver ORDER BY day;
RESET enable_seqscan;

------------------------------------------------------------------------------
-- 4. Operators beyond the ordering: prefix, selectivity, resolution.
------------------------------------------------------------------------------

CREATE FUNCTION semver_next_major(semver) RETURNS semver
LANGUAGE sql IMMUTABLE STRICT RETURN ROW(($1).major + 1, 0, 0, NULL)::semver;
CREATE OPERATOR !! (RIGHTARG = semver, FUNCTION = semver_next_major);
SELECT semver_text(!! semver('1.4.2')), semver_text(!! !! semver('0.1.0-beta'));
-- "++" is two "+" to the lexer: a name may not end in + or -.
--@ error 42601
CREATE OPERATOR ++ (RIGHTARG = semver, FUNCTION = semver_next_major);
--@ error 42P13
CREATE OPERATOR !# (RIGHTARG = semver, FUNCTION = semver_next_major, HASHES);
--@ error 42P13
CREATE OPERATOR #< (LEFTARG = semver, RIGHTARG = semver, FUNCTION = semver_cmp, MERGES);
--@ error 42P13
CREATE OPERATOR !# (LEFTARG = semver, FUNCTION = semver_next_major);

-- An equality on integers, first without selectivity estimators.
CREATE FUNCTION same_int(int, int) RETURNS bool LANGUAGE internal
IMMUTABLE STRICT LEAKPROOF AS 'int4eq';
CREATE OPERATOR === (LEFTARG = int, RIGHTARG = int, FUNCTION = same_int);
EXPLAIN SELECT * FROM releases WHERE size_kb === 113;
ALTER OPERATOR === (int, int) SET (RESTRICT = eqsel, JOIN = eqjoinsel);
EXPLAIN SELECT * FROM releases WHERE size_kb === 113;
EXPLAIN SELECT * FROM releases r JOIN advisories a ON a.id === r.id;
-- Marked hashable without a hash class: the planner believes it, the
-- executor finds no hash function.
ALTER OPERATOR === (int, int) SET (HASHES, MERGES);
SELECT oprcanhash, oprcanmerge, oprrest, oprjoin FROM pg_operator
WHERE oprname = '===' ORDER BY oid;
SET enable_mergejoin = off;
SET enable_nestloop = off;
--@ error XX000
EXPLAIN (COSTS OFF) SELECT count(*) FROM releases r JOIN advisories a ON a.id === r.id;
-- Merge join needs a btree family: MERGES alone gives the planner nothing.
SET enable_hashjoin = off;
EXPLAIN (COSTS OFF) SELECT count(*) FROM releases r JOIN advisories a ON a.id === r.id;
RESET enable_hashjoin;
RESET enable_mergejoin;
RESET enable_nestloop;

-- User-defined operators share one precedence: below + and *, above = and
-- comparison, and to the left.
SELECT 2 === 1 + 1, 6 === 2 * 3, 2 === 1 = false;
--@ error 42883
SELECT 1 === 1 === 1;

-- The same name in another schema; the search path decides.
CREATE FUNCTION alt.same_mod10(int, int) RETURNS bool LANGUAGE sql
IMMUTABLE STRICT RETURN $1 % 10 = $2 % 10;
CREATE OPERATOR alt.=== (LEFTARG = int, RIGHTARG = int, FUNCTION = alt.same_mod10);
SELECT 13 === 3, 13 OPERATOR(alt.===) 3, 13 OPERATOR(ext.===) 3;
SET search_path = alt, ext, public;
SELECT 13 === 3;
SET search_path = ext, public;
-- Two candidates of one category and no preferred type: not unique.
CREATE FUNCTION same_num(numeric, numeric) RETURNS bool LANGUAGE sql
IMMUTABLE STRICT RETURN $1 = $2;
CREATE OPERATOR === (LEFTARG = numeric, RIGHTARG = numeric, FUNCTION = same_num);
--@ error 42725
SELECT '7' === '7';
SELECT '7' === 7, 7.0 === 7;
--@ error 42883
SELECT true === false;
--@ error 42883
SELECT 1 OPERATOR(alt.===) 1.5;

------------------------------------------------------------------------------
-- 5. Ranges and multiranges.
------------------------------------------------------------------------------

CREATE FUNCTION semver_diff(a semver, b semver) RETURNS float8
LANGUAGE sql IMMUTABLE STRICT
RETURN (((a).major - (b).major) * 10000 + ((a).minor - (b).minor) * 100
        + ((a).patch - (b).patch))::float8;
CREATE TYPE semver_range AS RANGE (
    SUBTYPE = semver, SUBTYPE_OPCLASS = semver_ops, SUBTYPE_DIFF = semver_diff,
    MULTIRANGE_TYPE_NAME = semver_ranges);
-- A range of text with a collation of its own, and one whose difference
-- function is a built-in.
CREATE TYPE c_text_range AS RANGE (SUBTYPE = text, COLLATION = "C");
CREATE TYPE ratio_range AS RANGE (SUBTYPE = float8, SUBTYPE_DIFF = float8mi);
SELECT t.typname, r.rngsubtype::regtype, r.rngsubopc::regclass IS NULL AS no_opc,
       r.rngcollation::regcollation, r.rngsubdiff, m.typname AS multirange
FROM pg_range r JOIN pg_type t ON t.oid = r.rngtypid JOIN pg_type m ON m.oid = r.rngmultitypid
WHERE t.typnamespace = 'ext'::regnamespace ORDER BY 1;
SELECT p.oid::regprocedure, p.prorettype::regtype
FROM pg_proc p WHERE p.prorettype IN ('semver_range'::regtype, 'semver_ranges'::regtype)
ORDER BY 1::text;

SELECT semver_range(semver('1.0.0'), semver('2.0.0')) @> semver('2.0.0-rc1'),
       semver_range(semver('1.0.0'), semver('2.0.0')) @> semver('1.0.0-rc1'),
       semver_range(semver('1.0.0'), semver('2.0.0'), '(]') @> semver('2.0.0'),
       isempty(semver_range(semver('1.0.0'), semver('1.0.0'), '[)')),
       c_text_range('B', 'a') @> 'Z'::text,
       ratio_range(0.25, 0.75) - ratio_range(0.5, 1);
--@ error 22000
SELECT semver_range(semver('2.0.0'), semver('1.0.0'));
--@ error 22000
SELECT c_text_range('b', 'B');
SELECT semver_ranges(semver_range(semver('1.0.0'), semver('1.5.0')),
                     semver_range(semver('1.4.0'), semver('2.0.0')),
                     semver_range(semver('3.0.0'), NULL)),
       semver_ranges() = '{}'::semver_ranges,
       semver_ranges(semver_range(semver('1.0.0'), semver('2.0.0'))) @> semver('1.9.9-beta');

-- Which releases each advisory affects: everything before the fix.
CREATE TABLE affected (adv int, span semver_range);
INSERT INTO affected
SELECT id, semver_range(semver('0.0.0'), fixed_in) FROM advisories WHERE id <= 8;
SELECT adv, span, upper(span) FROM affected ORDER BY adv;
SELECT range_agg(span), range_intersect_agg(span) FROM affected WHERE adv > 4;
CREATE INDEX affected_span ON affected USING gist (span);
SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT adv FROM affected WHERE span @> semver('1.1.1');
SELECT adv FROM affected WHERE span @> semver('1.1.1') ORDER BY adv;
RESET enable_seqscan;

------------------------------------------------------------------------------
-- 6. Shell types, and a composite type that tables use.
------------------------------------------------------------------------------

CREATE TYPE checksum;
SELECT typname, typisdefined, typtype, typlen FROM pg_type WHERE typname = 'checksum';
--@ error 42P13
CREATE FUNCTION checksum_in(cstring) RETURNS checksum LANGUAGE sql AS $$ SELECT NULL $$;
--@ error 0A000
CREATE FUNCTION checksum_in(cstring) RETURNS checksum LANGUAGE plpgsql
AS $$ BEGIN RETURN NULL; END $$;
--@ error 42P17
CREATE TYPE checksum (INPUT = textin, OUTPUT = textout);
--@ error 42704
CREATE TABLE checks (c checksum);
DROP TYPE checksum;

CREATE TYPE pkg_meta AS (homepage text, license text);
CREATE TABLE packages (name text PRIMARY KEY, meta pkg_meta, maintainers int);
CREATE TABLE package_meta_drafts OF pkg_meta (license WITH OPTIONS DEFAULT 'none');
INSERT INTO packages VALUES
    ('anvil', ROW('https://anvil.example', 'MIT'), 3),
    ('bellows', ROW('https://bellows.example', 'BSD'), 1),
    ('crucible', ROW(NULL, 'GPL'), 2),
    ('dross', NULL, 0);
INSERT INTO package_meta_drafts (homepage) VALUES ('https://draft.example');
-- A typed table follows its type only when told to.
--@ error 2BP01
ALTER TYPE pkg_meta ADD ATTRIBUTE stars int;
ALTER TYPE pkg_meta ADD ATTRIBUTE stars int CASCADE;
UPDATE packages SET meta.stars = maintainers * 100 WHERE name <> 'dross';
-- A column of the type pins the types of its attributes.
--@ error 0A000
ALTER TYPE pkg_meta ALTER ATTRIBUTE stars TYPE bigint CASCADE;
ALTER TYPE pkg_meta RENAME ATTRIBUTE homepage TO url CASCADE;
ALTER TYPE pkg_meta DROP ATTRIBUTE license CASCADE;
SELECT name, meta, (meta).url, (meta).stars FROM packages ORDER BY name;
SELECT * FROM package_meta_drafts;
SELECT attrelid::regclass, attnum, attname, format_type(atttypid, atttypmod), attisdropped
FROM pg_attribute
WHERE attrelid IN ('pkg_meta'::regclass, 'package_meta_drafts'::regclass) AND attnum > 0
ORDER BY 1::text, 2;

------------------------------------------------------------------------------
-- 7. Domains.
------------------------------------------------------------------------------

CREATE DOMAIN pos_int AS int NOT NULL DEFAULT 1
    CONSTRAINT positive CHECK (VALUE > 0)
    CONSTRAINT not_huge CHECK (VALUE < 1000000);
CREATE DOMAIN even_pos AS pos_int CONSTRAINT even CHECK (VALUE % 2 = 0);
CREATE DOMAIN tag_list AS text[]
    CONSTRAINT few CHECK (cardinality(VALUE) <= 3)
    CONSTRAINT no_null_tags CHECK (array_position(VALUE, NULL) IS NULL);
CREATE DOMAIN stable_version AS semver
    CONSTRAINT untagged CHECK (coalesce((VALUE).pre, '') = '');
CREATE DOMAIN known_span AS semver_range CONSTRAINT bounded CHECK (NOT upper_inf(VALUE));
CREATE TYPE build_info AS (builder text, seconds pos_int);
SELECT t.typname, t.typbasetype::regtype, t.typnotnull, t.typdefault,
       c.conname, pg_get_constraintdef(c.oid)
FROM pg_type t LEFT JOIN pg_constraint c ON c.contypid = t.oid
WHERE t.typtype = 'd' AND t.typnamespace = 'ext'::regnamespace ORDER BY 1, 5;

SELECT 4::even_pos, ARRAY['x', 'y']::tag_list, semver('1.0.0')::stable_version,
       ARRAY[2, 4]::even_pos[], ROW('ci', 30)::build_info;
--@ error 23514
SELECT 3::even_pos;
--@ error 23514
SELECT 0::even_pos;
--@ error 23502
SELECT NULL::pos_int;
--@ error 23514
SELECT ARRAY['a', NULL]::tag_list;
--@ error 23514
SELECT semver_range(semver('1.0.0'), NULL)::known_span;
-- Arrays of a domain check every element; composites check every field.
--@ error 23514
SELECT ARRAY[2, 5]::even_pos[];
--@ error 23514
SELECT ROW('ci', -30)::build_info;

CREATE TABLE builds (
    id      int PRIMARY KEY,
    v       stable_version,
    tags    tag_list,
    workers pos_int,
    info    build_info,
    span    known_span
);
INSERT INTO builds (id, v, tags, info, span)
SELECT g, ROW(g % 3, g % 4, g, NULL)::semver,
       CASE WHEN g % 4 = 0 THEN ARRAY['nightly'] ELSE ARRAY['release', 'signed'] END,
       ROW('runner' || g % 2, g * 10)::build_info,
       semver_range(semver('0.0.1'), ROW(g % 3 + 1, 0, 0, NULL)::semver)
FROM generate_series(1, 12) g;
SELECT id, semver_text(v), tags, workers, info, span FROM builds ORDER BY id;
--@ error 23514
UPDATE builds SET info.seconds = 0 WHERE id = 3;
--@ error 23514
UPDATE builds SET tags[4] = 'extra' WHERE id = 3;
UPDATE builds SET tags[2] = 'verified' WHERE id = 3 RETURNING tags;
--@ error 23514
INSERT INTO builds (id, v) VALUES (13, ROW(1, 0, 0, 'rc1'));

-- A function's result is checked against its declared domain.
CREATE FUNCTION spare_workers(n int) RETURNS pos_int LANGUAGE sql RETURN n - 2;
SELECT spare_workers(5);
--@ error 23514
SELECT spare_workers(2);
-- So is a PL/pgSQL variable, at every assignment and at its declaration.
--@ error 23514
DO $$
DECLARE w even_pos := 8;
BEGIN
    w := w / 2;
    RAISE NOTICE 'w = %', w;
    w := w - 3;
END $$;
--@ error 23502
DO $$ DECLARE w pos_int; BEGIN RAISE NOTICE 'unreached'; END $$;

-- A domain inside a composite type that a table stores cannot gain a
-- constraint: the stored values would not be checked.
--@ error 0A000
ALTER DOMAIN pos_int ADD CONSTRAINT under_100 CHECK (VALUE < 100);
-- Constraints added later: existing rows are checked unless NOT VALID.
--@ error 23514
ALTER DOMAIN tag_list ADD CONSTRAINT no_nightly CHECK (NOT VALUE @> ARRAY['nightly']);
ALTER DOMAIN tag_list ADD CONSTRAINT no_nightly CHECK (NOT VALUE @> ARRAY['nightly']) NOT VALID;
--@ error 23514
INSERT INTO builds (id, v, tags) VALUES (13, ROW(1, 0, 0, NULL), ARRAY['nightly']);
--@ error 23514
ALTER DOMAIN tag_list VALIDATE CONSTRAINT no_nightly;
UPDATE builds SET tags = ARRAY['snapshot'] WHERE tags @> ARRAY['nightly'];
ALTER DOMAIN tag_list VALIDATE CONSTRAINT no_nightly;
ALTER DOMAIN tag_list DROP CONSTRAINT few;
INSERT INTO builds (id, v, tags) VALUES (13, ROW(1, 0, 0, NULL), ARRAY['a', 'b', 'c', 'd']),
                                        (14, NULL, NULL);
--@ error 23502
ALTER DOMAIN stable_version SET NOT NULL;
ALTER DOMAIN pos_int SET DEFAULT 2;
INSERT INTO builds (id, v) VALUES (15, ROW(2, 0, 0, NULL));
SELECT id, tags, workers FROM builds WHERE id >= 12 ORDER BY id;
SELECT conname, convalidated, pg_get_constraintdef(oid) FROM pg_constraint
WHERE contypid = 'tag_list'::regtype ORDER BY conname;

------------------------------------------------------------------------------
-- 8. Casts.
------------------------------------------------------------------------------

-- Every type has I/O casts of its own: explicit from text, by assignment
-- to text.  A cast in pg_cast replaces them.
CREATE TABLE version_notes (id int, label text, v semver);
INSERT INTO version_notes VALUES (1, semver('1.0.0-rc1'), '(1,0,0,)'::text::semver);
--@ error 22P02
SELECT '1.2.3'::text::semver;
CREATE CAST (semver AS text) WITH FUNCTION semver_text(semver);
CREATE CAST (text AS semver) WITH FUNCTION semver(text);
SELECT semver('1.2.3-rc1')::text, '1.2.3'::text::semver, CAST('2.0.0-beta'::text AS semver);
-- Explicit only: an assignment no longer finds a cast.
--@ error 42804
INSERT INTO version_notes VALUES (2, semver('1.0.0-rc1'), NULL);
DROP CAST (semver AS text);
DROP CAST (text AS semver);
CREATE CAST (semver AS text) WITH FUNCTION semver_text(semver) AS ASSIGNMENT;
CREATE CAST (text AS semver) WITH FUNCTION semver(text) AS ASSIGNMENT;
INSERT INTO version_notes VALUES (2, semver('1.0.0-rc1'), '2.0.0'::text);
SELECT id, label, v FROM version_notes ORDER BY id;
-- A function taking text does not accept a version: that needs IMPLICIT.
--@ error 42883
SELECT length(semver('1.0.0'));

-- An enum to another enum through text: only the labels they share convert.
CREATE TYPE channel AS ENUM ('dev', 'alpha', 'beta', 'rc', 'stable', 'lts');
CREATE FUNCTION channel_rank(c channel) RETURNS int LANGUAGE sql IMMUTABLE
RETURN array_position(enum_range(NULL::channel), c);
--@ error 42846
SELECT 'beta'::release_stage::channel;
CREATE CAST (release_stage AS channel) WITH INOUT AS ASSIGNMENT;
--@ error 22P02
SELECT stage::channel FROM releases WHERE stage = 'eol' LIMIT 1;
CREATE TABLE subscriptions (pkg text, ch channel);
INSERT INTO subscriptions SELECT DISTINCT pkg, stage FROM releases WHERE stage IN ('rc', 'beta');
--@ error 42883
SELECT channel_rank(stage) FROM releases LIMIT 1;
--@ error 42846
SELECT 'lts'::channel UNION SELECT stage FROM releases WHERE stage = 'rc';
DROP CAST (release_stage AS channel);
CREATE CAST (release_stage AS channel) WITH INOUT AS IMPLICIT;
SELECT stage, channel_rank(stage), count(*) FROM releases WHERE stage <> 'eol'
GROUP BY stage ORDER BY stage;
SELECT x, pg_typeof(x) FROM (SELECT 'lts'::channel UNION SELECT stage FROM releases
                            WHERE stage IN ('rc', 'beta')) u(x) ORDER BY x;
SELECT pkg, ch FROM subscriptions ORDER BY pkg, ch;

-- Without a function, only between base types stored alike: the bits are
-- reinterpreted.
--@ error 42P17
CREATE CAST (release_stage AS oid) WITHOUT FUNCTION;
--@ error 42P17
CREATE CAST (xid AS bigint) WITHOUT FUNCTION;
CREATE CAST (xid AS int) WITHOUT FUNCTION;
SELECT '4294967295'::xid::int, '2147483648'::xid::int, '7'::xid::int;

-- A version as a one-point range, implicitly: the multirange constructor
-- now takes versions.
CREATE FUNCTION semver_point(v semver) RETURNS semver_range LANGUAGE sql IMMUTABLE STRICT
RETURN semver_range(v, v, '[]');
--@ error 42883
SELECT semver_ranges(semver('1.0.0'), semver('1.1.0'));
CREATE CAST (semver AS semver_range) WITH FUNCTION semver_point(semver) AS IMPLICIT;
SELECT semver_ranges(semver('1.0.0'), semver('1.1.0'), semver('1.0.0'));
-- Casts to a domain are never used.
CREATE FUNCTION make_even(n int) RETURNS even_pos LANGUAGE sql IMMUTABLE RETURN n / 2 * 2;
CREATE CAST (int AS even_pos) WITH FUNCTION make_even(int);
--@ error 23514
SELECT 7::even_pos;
SELECT castsource::regtype, casttarget::regtype, castfunc::regprocedure, castcontext, castmethod
FROM pg_cast WHERE oid >= 16384 ORDER BY 1::text, 2::text;

------------------------------------------------------------------------------
-- 9. Aggregates.
------------------------------------------------------------------------------

-- A step that is not strict sees the NULLs; a strict one is skipped.
CREATE FUNCTION sumsq_step(acc bigint, x int) RETURNS bigint
LANGUAGE sql IMMUTABLE PARALLEL SAFE RETURN acc + x::bigint * x;
CREATE FUNCTION sumsq_step_strict(acc bigint, x int) RETURNS bigint
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE RETURN acc + x::bigint * x;
CREATE AGGREGATE sumsq_lenient(int) (SFUNC = sumsq_step, STYPE = bigint, INITCOND = '0');
CREATE AGGREGATE sumsq(int) (SFUNC = sumsq_step_strict, STYPE = bigint, INITCOND = '0',
    COMBINEFUNC = int8pl, PARALLEL = SAFE);
SELECT sumsq_lenient(x), sumsq(x), count(x),
       sumsq_lenient(x) FILTER (WHERE x IS NOT NULL),
       sumsq(x) FILTER (WHERE false)
FROM (VALUES (1), (NULL), (3)) t(x);
-- A strict step with no initial value starts from the first non-NULL
-- input, which must then be of the state type.
CREATE AGGREGATE product(bigint) (SFUNC = int8mul, STYPE = bigint);
SELECT product(x), product(x) FILTER (WHERE x > 2), product(x) FILTER (WHERE x IS NULL)
FROM (VALUES (NULL::bigint), (2), (NULL), (5), (7)) t(x);
--@ error 42P13
CREATE AGGREGATE sumsq_noinit(int) (SFUNC = sumsq_step_strict, STYPE = bigint);

-- Several arguments, a final function.
CREATE FUNCTION wavg_step(st numeric[], x numeric, w numeric) RETURNS numeric[]
LANGUAGE sql IMMUTABLE STRICT RETURN ARRAY[st[1] + x * w, st[2] + w];
CREATE FUNCTION wavg_final(st numeric[]) RETURNS numeric
LANGUAGE sql IMMUTABLE STRICT RETURN round(st[1] / nullif(st[2], 0), 4);
CREATE AGGREGATE wavg(numeric, numeric) (SFUNC = wavg_step, STYPE = numeric[],
    FINALFUNC = wavg_final, INITCOND = '{0,0}');
SELECT pkg, wavg(size_kb, downloads), round(avg(size_kb), 4), sumsq(size_kb)
FROM releases GROUP BY pkg ORDER BY pkg;

-- Variadic and polymorphic.
CREATE FUNCTION least_step(acc anyelement, VARIADIC xs anyarray) RETURNS anyelement
LANGUAGE sql IMMUTABLE AS $$ SELECT least(acc, min(x)) FROM unnest(xs) x $$;
CREATE AGGREGATE least_of(VARIADIC anyarray) (SFUNC = least_step, STYPE = anyelement);
CREATE AGGREGATE collect(anycompatible) (SFUNC = array_append, STYPE = anycompatiblearray,
    INITCOND = '{}');
CREATE FUNCTION greatest3(a anycompatible, b anycompatible, c anycompatible)
RETURNS anycompatible LANGUAGE sql IMMUTABLE AS $$ SELECT greatest(a, b, c) $$;
CREATE AGGREGATE greatest_of(anycompatible, anycompatible) (SFUNC = greatest3,
    STYPE = anycompatible);
SELECT pkg, least_of(downloads, size_kb),
       least_of(VARIADIC ARRAY[downloads, size_kb, id + 1000]),
       least_of(semver_text(v)),
       greatest_of(downloads, size_kb * 1.5),
       pg_typeof(greatest_of(downloads, size_kb * 1.5)),
       collect(stage ORDER BY v DESC) FILTER (WHERE (v).major = 3 AND (v).minor < 2),
       collect(DISTINCT stage)
FROM releases GROUP BY pkg ORDER BY pkg;

-- A state of one type and a result of the input's type: the final
-- function gets a dummy argument of the input type to tell it which.
CREATE FUNCTION text_max_step(st text, x anyelement) RETURNS text LANGUAGE sql IMMUTABLE
AS $$ SELECT CASE WHEN x IS NULL THEN st ELSE greatest(st, x::text) END $$;
CREATE FUNCTION text_max_final(st text, dummy anyelement) RETURNS anyelement
LANGUAGE plpgsql IMMUTABLE AS $$
DECLARE r dummy%TYPE;
BEGIN
    r := st;
    RETURN r;
END $$;
--@ error 42883
CREATE AGGREGATE text_max(anyelement) (SFUNC = text_max_step, STYPE = text,
    FINALFUNC = text_max_final);
CREATE AGGREGATE text_max(anyelement) (SFUNC = text_max_step, STYPE = text,
    FINALFUNC = text_max_final, FINALFUNC_EXTRA, FINALFUNC_MODIFY = READ_ONLY);
SELECT text_max(downloads), max(downloads), text_max(stage), max(stage),
       pg_typeof(text_max(stage)), semver_text(text_max(v))
FROM releases;

-- Ordered-set and hypothetical-set aggregates, from built-in support
-- functions and from SQL.
CREATE AGGREGATE my_percentile_disc(float8 ORDER BY anyelement) (
    STYPE = internal, SFUNC = ordered_set_transition,
    FINALFUNC = percentile_disc_final, FINALFUNC_EXTRA = true, FINALFUNC_MODIFY = READ_WRITE);
CREATE AGGREGATE my_rank(VARIADIC "any" ORDER BY VARIADIC "any") (
    STYPE = internal, SFUNC = ordered_set_transition_multi,
    FINALFUNC = rank_final, FINALFUNC_EXTRA = true, HYPOTHETICAL);
CREATE FUNCTION array_push(st anyarray, x anyelement) RETURNS anyarray LANGUAGE sql
IMMUTABLE AS $$ SELECT st || x $$;
CREATE FUNCTION lower_median_final(st anyarray) RETURNS anyelement LANGUAGE sql IMMUTABLE
AS $$ SELECT x FROM unnest(st) x ORDER BY x OFFSET (cardinality(st) - 1) / 2 LIMIT 1 $$;
CREATE AGGREGATE lower_median(ORDER BY anyelement) (SFUNC = array_push,
    STYPE = anyarray, INITCOND = '{}', FINALFUNC = lower_median_final);
SELECT pkg,
       my_percentile_disc(0.5) WITHIN GROUP (ORDER BY size_kb),
       percentile_disc(0.5) WITHIN GROUP (ORDER BY size_kb),
       lower_median() WITHIN GROUP (ORDER BY size_kb),
       semver_text(lower_median() WITHIN GROUP (ORDER BY v)),
       my_rank(300) WITHIN GROUP (ORDER BY size_kb),
       rank(300) WITHIN GROUP (ORDER BY size_kb),
       my_rank(2, 'stable') WITHIN GROUP (ORDER BY (v).major, stage)
FROM releases GROUP BY pkg ORDER BY pkg;
--@ error 42809
SELECT lower_median(size_kb) FROM releases;
--@ error 42883
SELECT sumsq(size_kb) WITHIN GROUP (ORDER BY size_kb) FROM releases;

-- A moving aggregate: an inverse step lets a sliding window frame drop the
-- row that leaves it, and returning NULL from it asks for a fresh start.
CREATE FUNCTION max_add(st int, x int) RETURNS int LANGUAGE plpgsql IMMUTABLE STRICT AS $$
BEGIN
    RAISE NOTICE 'add % to %', x, st;
    RETURN greatest(st, x);
END $$;
CREATE FUNCTION max_remove(st int, x int) RETURNS int LANGUAGE plpgsql IMMUTABLE STRICT AS $$
BEGIN
    IF x < st THEN
        RAISE NOTICE 'remove % from %', x, st;
        RETURN st;
    END IF;
    RAISE NOTICE 'remove % from %: start again', x, st;
    RETURN NULL;
END $$;
CREATE FUNCTION max_remove_lenient(st int, x int) RETURNS int LANGUAGE sql IMMUTABLE
RETURN st;
--@ error 42P13
CREATE AGGREGATE moving_max(int) (SFUNC = int4larger, STYPE = int,
    MSFUNC = max_add, MINVFUNC = max_remove_lenient, MSTYPE = int);
CREATE AGGREGATE moving_max(int) (SFUNC = int4larger, STYPE = int,
    MSFUNC = max_add, MINVFUNC = max_remove, MSTYPE = int);
SELECT i, x, moving_max(x) OVER w, max(x) OVER w
FROM (VALUES (1, 5), (2, 3), (3, 8), (4, 1), (5, 2), (6, 7), (7, NULL), (8, 4)) t(i, x)
WINDOW w AS (ORDER BY i ROWS BETWEEN 2 PRECEDING AND CURRENT ROW) ORDER BY i;
-- Outside a sliding frame only the plain step runs; and a strict function
-- is not called at all for a NULL argument.
SELECT moving_max(x), max_add(NULL, 3), max_add(4, NULL)
FROM (VALUES (5), (9)) t(x);

-- Aggregates as window functions, in grouping sets.
SELECT id, size_kb, sumsq(size_kb) OVER (PARTITION BY pkg ORDER BY v ROWS 1 PRECEDING),
       wavg(size_kb, 1) OVER (PARTITION BY pkg ORDER BY v),
       semver_text(newest(v) OVER (PARTITION BY pkg ORDER BY size_kb))
FROM releases WHERE (v).major = 2 AND (v).minor = 1 ORDER BY pkg, v;
SELECT pkg, stage, sumsq(size_kb), sumsq(DISTINCT size_kb % 10), count(*), GROUPING(pkg, stage)
FROM releases GROUP BY GROUPING SETS ((pkg), (stage), ()) ORDER BY 6, 1, 2;

-- A combine function and PARALLEL SAFE allow partial aggregation in
-- workers; the answer is the serial one.
CREATE TABLE samples AS SELECT g AS id, (g * 7919) % 1000 AS x FROM generate_series(1, 20000) g;
ANALYZE samples;
SET parallel_setup_cost = 0;
SET parallel_tuple_cost = 0;
SET min_parallel_table_scan_size = 0;
EXPLAIN (COSTS OFF) SELECT sumsq(x), count(*) FROM samples;
SELECT sumsq(x), count(*) FROM samples;
EXPLAIN (COSTS OFF) SELECT sumsq_lenient(x) FROM samples;
SET max_parallel_workers_per_gather = 0;
SELECT sumsq(x), sumsq_lenient(x), count(*) FROM samples;
RESET max_parallel_workers_per_gather;
RESET parallel_setup_cost;
RESET parallel_tuple_cost;
RESET min_parallel_table_scan_size;

CREATE ROLE aggregate_keeper;
ALTER AGGREGATE sumsq_lenient(int) RENAME TO sumsq_nullable;
ALTER AGGREGATE product(bigint) SET SCHEMA alt;
ALTER AGGREGATE alt.product(bigint) OWNER TO aggregate_keeper;
SELECT a.aggfnoid::regprocedure, a.aggkind, a.aggnumdirectargs, a.aggtransfn, a.aggfinalfn,
       a.aggcombinefn, a.aggmtransfn, a.aggminvtransfn, a.aggfinalextra, a.aggfinalmodify,
       a.aggsortop::regoperator, a.aggtranstype::regtype, a.aggmtranstype::regtype,
       a.agginitval, p.proparallel, p.proowner::regrole
FROM pg_aggregate a JOIN pg_proc p ON p.oid = a.aggfnoid
WHERE a.aggfnoid >= 16384::oid ORDER BY 1::text;

------------------------------------------------------------------------------
-- 10. What the planner reads from a function's definition.
------------------------------------------------------------------------------

CREATE FUNCTION is_popular(n int) RETURNS bool LANGUAGE plpgsql STABLE COST 1000
AS $$ BEGIN RETURN n > 500; END $$;
CREATE FUNCTION is_small(kb int) RETURNS bool LANGUAGE plpgsql STABLE COST 1
AS $$ BEGIN RETURN kb < 200; END $$;
EXPLAIN SELECT id FROM releases WHERE is_popular(downloads) AND is_small(size_kb);
ALTER FUNCTION is_popular(int) COST 0.5;
EXPLAIN SELECT id FROM releases WHERE is_popular(downloads) AND is_small(size_kb);
CREATE FUNCTION latest_versions(n int) RETURNS SETOF text LANGUAGE plpgsql STABLE ROWS 3
AS $$
BEGIN
    RETURN QUERY SELECT semver_text(d.v) FROM (SELECT DISTINCT v FROM releases) d
                 ORDER BY d.v DESC LIMIT n;
END $$;
EXPLAIN SELECT * FROM latest_versions(3);
SELECT * FROM latest_versions(3);
--@ error 22023
CREATE FUNCTION one_row(int) RETURNS int LANGUAGE sql ROWS 10 RETURN 1;
--@ error 42883
CREATE FUNCTION with_support(int) RETURNS int LANGUAGE sql SUPPORT semver_hash RETURN $1;
-- A security barrier keeps functions that are not leakproof above it.
CREATE VIEW public_releases WITH (security_barrier) AS
    SELECT id, pkg, v, downloads, size_kb FROM releases WHERE stage <> 'eol';
EXPLAIN (COSTS OFF) SELECT id FROM public_releases WHERE is_small(size_kb);
EXPLAIN (COSTS OFF) SELECT id FROM public_releases WHERE size_kb === 113;
ALTER FUNCTION is_small(int) LEAKPROOF;
EXPLAIN (COSTS OFF) SELECT id FROM public_releases WHERE is_small(size_kb);
SELECT count(*) FROM public_releases WHERE is_popular(downloads) AND is_small(size_kb);
SELECT proname, procost, prorows, proleakproof, proisstrict, proparallel, provolatile
FROM pg_proc
WHERE proname IN ('is_popular', 'is_small', 'latest_versions', 'same_int', 'semver_cmp')
ORDER BY 1;

------------------------------------------------------------------------------
-- 11. Function bodies: standard SQL against a string.
------------------------------------------------------------------------------

CREATE TABLE mirrors (pkg text, url text);
INSERT INTO mirrors VALUES ('anvil', 'https://m1.example'), ('anvil', 'https://m2.example'),
                           ('dross', 'https://m1.example');
CREATE FUNCTION mirror_count_atomic(p text) RETURNS bigint LANGUAGE sql STABLE
BEGIN ATOMIC
    SELECT count(*) FROM mirrors WHERE pkg = p;
END;
CREATE FUNCTION mirror_count_return(p text) RETURNS bigint LANGUAGE sql STABLE
RETURN (SELECT count(*) FROM mirrors WHERE pkg = p);
CREATE FUNCTION mirror_count_string(p text) RETURNS bigint LANGUAGE sql STABLE
AS $$ SELECT count(*) FROM mirrors WHERE pkg = p $$;
SELECT mirror_count_atomic('anvil'), mirror_count_return('dross'), mirror_count_string('anvil');
SELECT * FROM dependents('pg_class', 'mirrors'::regclass) ORDER BY 1;
--@ error 2BP01
DROP TABLE mirrors;
-- A standard body follows a rename; a string body is parsed at each call.
ALTER TABLE mirrors RENAME COLUMN pkg TO package;
SELECT pg_get_functiondef('mirror_count_atomic'::regproc);
SELECT mirror_count_atomic('anvil'), mirror_count_return('dross');
--@ error 42703
SELECT mirror_count_string('anvil');
DROP TABLE mirrors CASCADE;
SELECT proname FROM pg_proc WHERE proname LIKE 'mirror_count%' ORDER BY 1;
--@ error 42P01
SELECT mirror_count_string('anvil');

------------------------------------------------------------------------------
-- 12. Collations.
------------------------------------------------------------------------------

CREATE COLLATION ci (provider = icu, locale = 'und-u-ks-level2', deterministic = false);
CREATE COLLATION ch_after_h (provider = icu, locale = 'und', rules = '&h < ch');
CREATE COLLATION ci_too FROM ci;
CREATE COLLATION c_too FROM "C";
--@ error 0A000
CREATE COLLATION libc_ci (provider = libc, locale = 'C', deterministic = false);
SELECT collname, collprovider, collisdeterministic, collcollate, colllocale, collicurules
FROM pg_collation WHERE collnamespace = 'ext'::regnamespace ORDER BY 1;
SELECT 'Anvil' = 'ANVIL' COLLATE ci, 'Anvil' = 'ANVIL' COLLATE ci_too,
       'Anvil' = 'ANVIL' COLLATE c_too, 'ANVIL-2' LIKE 'anvil%' COLLATE ci,
       count(DISTINCT a COLLATE ci), count(DISTINCT a)
FROM unnest(ARRAY['Bell', 'BELL', 'bell', 'Belt']) a;
SELECT w, rank() OVER (ORDER BY w COLLATE ch_after_h), rank() OVER (ORDER BY w COLLATE "C")
FROM unnest(ARRAY['cz', 'chain', 'hz', 'ca', 'ice', 'h']) w ORDER BY 2;

CREATE TABLE aliases (alias text COLLATE ci PRIMARY KEY, pkg text NOT NULL);
INSERT INTO aliases VALUES ('Anvil', 'anvil'), ('chisel', 'crucible'), ('Hammer', 'anvil'),
                           ('cinder', 'dross');
--@ error 23505
INSERT INTO aliases VALUES ('HAMMER', 'bellows');
CREATE INDEX aliases_sorted ON aliases (alias COLLATE ch_after_h);
SELECT alias, pkg FROM aliases WHERE alias = 'anvil' OR alias = 'HAMMER' ORDER BY alias;
SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT alias FROM aliases ORDER BY alias COLLATE ch_after_h;
SELECT alias FROM aliases ORDER BY alias COLLATE ch_after_h;
RESET enable_seqscan;

------------------------------------------------------------------------------
-- 13. Text search.
------------------------------------------------------------------------------

CREATE TEXT SEARCH DICTIONARY pkg_stop (TEMPLATE = simple, STOPWORDS = english, ACCEPT = false);
CREATE TEXT SEARCH DICTIONARY pkg_stem (TEMPLATE = snowball, LANGUAGE = english,
    STOPWORDS = english);
CREATE TEXT SEARCH CONFIGURATION pkg_search (COPY = simple);
ALTER TEXT SEARCH CONFIGURATION pkg_search
    ALTER MAPPING FOR asciiword, word WITH pkg_stop, pkg_stem;
SELECT alias, token, dictionaries, dictionary, lexemes
FROM ts_debug('pkg_search', 'The anvils are being hammered into 42 shapes');
ALTER TEXT SEARCH CONFIGURATION pkg_search DROP MAPPING FOR int, uint;
ALTER TEXT SEARCH DICTIONARY pkg_stop (ACCEPT = true);
SELECT to_tsvector('pkg_search', 'The anvils are being hammered into 42 shapes'),
       to_tsvector('simple', 'The anvils are being hammered into 42 shapes');
ALTER TEXT SEARCH CONFIGURATION pkg_search ALTER MAPPING REPLACE pkg_stop WITH pkg_stem;
CREATE TABLE descriptions (
    pkg text PRIMARY KEY, body text,
    doc tsvector GENERATED ALWAYS AS (to_tsvector('pkg_search', body)) STORED);
INSERT INTO descriptions (pkg, body) VALUES
    ('anvil', 'An anvil for hammering versions into shape'),
    ('bellows', 'Bellows blow air at the fire'),
    ('crucible', 'Crucibles melt and mix metals; hammering not included');
SELECT pkg, doc FROM descriptions WHERE doc @@ to_tsquery('pkg_search', 'hammers') ORDER BY pkg;
SELECT t.alias, m.mapseqno, m.mapdict::regdictionary
FROM pg_ts_config_map m JOIN ts_token_type('default') t ON t.tokid = m.maptokentype
WHERE m.mapcfg = 'pkg_search'::regconfig AND t.alias IN ('asciiword', 'word', 'int', 'email')
ORDER BY m.maptokentype, 2;
--@ error 2BP01
DROP TEXT SEARCH DICTIONARY pkg_stem;
--@ error 2BP01
DROP TEXT SEARCH CONFIGURATION pkg_search;

------------------------------------------------------------------------------
-- 14. Comments.
------------------------------------------------------------------------------

COMMENT ON TYPE semver IS 'a semantic version; pre is the pre-release tag';
COMMENT ON DOMAIN tag_list IS 'a few tags, none of them NULL';
COMMENT ON CONSTRAINT no_nightly ON DOMAIN tag_list IS 'nightlies are not releases';
COMMENT ON OPERATOR < (semver, semver) IS 'earlier version';
COMMENT ON OPERATOR !! (NONE, semver) IS 'the next major version';
COMMENT ON OPERATOR CLASS semver_ops USING btree IS 'semantic version order';
COMMENT ON OPERATOR FAMILY semver_fam USING btree IS 'versions and their text forms';
COMMENT ON AGGREGATE lower_median(ORDER BY anyelement) IS 'the lower of the middle values';
COMMENT ON FUNCTION semver_cmp(semver, semver) IS 'btree support function 1';
COMMENT ON CAST (semver AS text) IS 'canonical text form';
COMMENT ON COLLATION ci IS 'case-insensitive';
COMMENT ON TEXT SEARCH CONFIGURATION pkg_search IS 'package descriptions';
COMMENT ON TEXT SEARCH DICTIONARY pkg_stop IS 'English stop words';
SELECT pg_describe_object(classoid, objoid, objsubid), description
FROM pg_description WHERE objoid >= 16384 ORDER BY 1;
SELECT obj_description('semver'::regtype, 'pg_type'),
       obj_description('ci'::regcollation, 'pg_collation'),
       obj_description('pkg_search'::regconfig),
       obj_description('<(semver,semver)'::regoperator, 'pg_operator');

------------------------------------------------------------------------------
-- 15. Dependencies.
------------------------------------------------------------------------------

--@ error 2BP01
DROP FUNCTION semver_cmp(semver, semver);
--@ error 2BP01
DROP OPERATOR CLASS semver_hash_ops USING hash;
--@ error 2BP01
DROP DOMAIN pos_int;
--@ error 2BP01
DROP COLLATION ci;
--@ error 2BP01
DROP TYPE channel RESTRICT;
SELECT * FROM dependents('pg_type', 'even_pos'::regtype) ORDER BY 1;
DROP DOMAIN even_pos CASCADE;
SELECT castsource::regtype, casttarget::regtype FROM pg_cast
WHERE castsource = 'int'::regtype AND casttarget >= 16384::oid;
DROP SCHEMA alt CASCADE;
SELECT 13 === 3, '7' === 7;
DROP OPERATOR === (numeric, numeric);
SELECT '7' === '7';
