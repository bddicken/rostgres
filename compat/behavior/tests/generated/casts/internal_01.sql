-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Casts by the category of the source type, internal (1 of 1): 99 statements.
-- From char -> bpchar to pg_node_tree -> text.
--@ errors unchecked

CREATE TEMP TABLE gen_cast_bpchar (c bpchar);
CREATE TEMP TABLE gen_cast_bpchar_3 (c bpchar(3));
CREATE TEMP TABLE gen_cast_text (c text);
CREATE TEMP TABLE gen_cast_varchar (c "varchar");
CREATE TEMP TABLE gen_cast_varchar_3 (c "varchar"(3));
CREATE TEMP TABLE gen_cast_bytea (c bytea);

-- char -> bpchar
SELECT CAST(NULL::"char" AS bpchar);
SELECT CAST('a'::"char" AS bpchar);
SELECT CAST(''::"char" AS bpchar);
SELECT CAST('Z'::"char" AS bpchar);
SELECT CAST('\101'::"char" AS bpchar);
SELECT CAST('é'::"char" AS bpchar);
SELECT CAST('ab'::"char" AS bpchar);
INSERT INTO gen_cast_bpchar VALUES (NULL::"char") RETURNING c;
INSERT INTO gen_cast_bpchar VALUES ('a'::"char") RETURNING c;
INSERT INTO gen_cast_bpchar VALUES (''::"char") RETURNING c;
INSERT INTO gen_cast_bpchar VALUES ('Z'::"char") RETURNING c;
INSERT INTO gen_cast_bpchar VALUES ('\101'::"char") RETURNING c;
INSERT INTO gen_cast_bpchar VALUES ('é'::"char") RETURNING c;
INSERT INTO gen_cast_bpchar VALUES ('ab'::"char") RETURNING c;
SELECT CAST(NULL::"char" AS bpchar(3));
SELECT CAST('a'::"char" AS bpchar(3));
SELECT CAST(''::"char" AS bpchar(3));
SELECT CAST('Z'::"char" AS bpchar(3));
SELECT CAST('\101'::"char" AS bpchar(3));
SELECT CAST('é'::"char" AS bpchar(3));
SELECT CAST('ab'::"char" AS bpchar(3));
INSERT INTO gen_cast_bpchar_3 VALUES (NULL::"char") RETURNING c;
INSERT INTO gen_cast_bpchar_3 VALUES ('a'::"char") RETURNING c;
INSERT INTO gen_cast_bpchar_3 VALUES (''::"char") RETURNING c;
INSERT INTO gen_cast_bpchar_3 VALUES ('Z'::"char") RETURNING c;
INSERT INTO gen_cast_bpchar_3 VALUES ('\101'::"char") RETURNING c;
INSERT INTO gen_cast_bpchar_3 VALUES ('é'::"char") RETURNING c;
INSERT INTO gen_cast_bpchar_3 VALUES ('ab'::"char") RETURNING c;
-- char -> int4
SELECT CAST(NULL::"char" AS int4);
SELECT CAST('a'::"char" AS int4);
SELECT CAST(''::"char" AS int4);
SELECT CAST('Z'::"char" AS int4);
SELECT CAST('\101'::"char" AS int4);
SELECT CAST('é'::"char" AS int4);
SELECT CAST('ab'::"char" AS int4);
-- char -> text
SELECT CAST(NULL::"char" AS text);
SELECT CAST('a'::"char" AS text);
SELECT CAST(''::"char" AS text);
SELECT CAST('Z'::"char" AS text);
SELECT CAST('\101'::"char" AS text);
SELECT CAST('é'::"char" AS text);
SELECT CAST('ab'::"char" AS text);
INSERT INTO gen_cast_text VALUES (NULL::"char") RETURNING c;
INSERT INTO gen_cast_text VALUES ('a'::"char") RETURNING c;
INSERT INTO gen_cast_text VALUES (''::"char") RETURNING c;
INSERT INTO gen_cast_text VALUES ('Z'::"char") RETURNING c;
INSERT INTO gen_cast_text VALUES ('\101'::"char") RETURNING c;
INSERT INTO gen_cast_text VALUES ('é'::"char") RETURNING c;
INSERT INTO gen_cast_text VALUES ('ab'::"char") RETURNING c;
-- char -> varchar
SELECT CAST(NULL::"char" AS "varchar");
SELECT CAST('a'::"char" AS "varchar");
SELECT CAST(''::"char" AS "varchar");
SELECT CAST('Z'::"char" AS "varchar");
SELECT CAST('\101'::"char" AS "varchar");
SELECT CAST('é'::"char" AS "varchar");
SELECT CAST('ab'::"char" AS "varchar");
INSERT INTO gen_cast_varchar VALUES (NULL::"char") RETURNING c;
INSERT INTO gen_cast_varchar VALUES ('a'::"char") RETURNING c;
INSERT INTO gen_cast_varchar VALUES (''::"char") RETURNING c;
INSERT INTO gen_cast_varchar VALUES ('Z'::"char") RETURNING c;
INSERT INTO gen_cast_varchar VALUES ('\101'::"char") RETURNING c;
INSERT INTO gen_cast_varchar VALUES ('é'::"char") RETURNING c;
INSERT INTO gen_cast_varchar VALUES ('ab'::"char") RETURNING c;
SELECT CAST(NULL::"char" AS "varchar"(3));
SELECT CAST('a'::"char" AS "varchar"(3));
SELECT CAST(''::"char" AS "varchar"(3));
SELECT CAST('Z'::"char" AS "varchar"(3));
SELECT CAST('\101'::"char" AS "varchar"(3));
SELECT CAST('é'::"char" AS "varchar"(3));
SELECT CAST('ab'::"char" AS "varchar"(3));
INSERT INTO gen_cast_varchar_3 VALUES (NULL::"char") RETURNING c;
INSERT INTO gen_cast_varchar_3 VALUES ('a'::"char") RETURNING c;
INSERT INTO gen_cast_varchar_3 VALUES (''::"char") RETURNING c;
INSERT INTO gen_cast_varchar_3 VALUES ('Z'::"char") RETURNING c;
INSERT INTO gen_cast_varchar_3 VALUES ('\101'::"char") RETURNING c;
INSERT INTO gen_cast_varchar_3 VALUES ('é'::"char") RETURNING c;
INSERT INTO gen_cast_varchar_3 VALUES ('ab'::"char") RETURNING c;
-- pg_dependencies -> bytea
SELECT CAST(NULL::pg_dependencies AS bytea);
SELECT CAST('[{"attributes": [1], "dependency": 2, "degree": 0.5}]'::pg_dependencies AS bytea);
INSERT INTO gen_cast_bytea VALUES (NULL::pg_dependencies) RETURNING c;
INSERT INTO gen_cast_bytea VALUES ('[{"attributes": [1], "dependency": 2, "degree": 0.5}]'::pg_dependencies) RETURNING c;
-- pg_dependencies -> text
SELECT CAST(NULL::pg_dependencies AS text);
SELECT CAST('[{"attributes": [1], "dependency": 2, "degree": 0.5}]'::pg_dependencies AS text);
INSERT INTO gen_cast_text VALUES (NULL::pg_dependencies) RETURNING c;
INSERT INTO gen_cast_text VALUES ('[{"attributes": [1], "dependency": 2, "degree": 0.5}]'::pg_dependencies) RETURNING c;
-- pg_mcv_list -> bytea
SELECT CAST(NULL::pg_mcv_list AS bytea);
INSERT INTO gen_cast_bytea VALUES (NULL::pg_mcv_list) RETURNING c;
-- pg_mcv_list -> text
SELECT CAST(NULL::pg_mcv_list AS text);
INSERT INTO gen_cast_text VALUES (NULL::pg_mcv_list) RETURNING c;
-- pg_ndistinct -> bytea
SELECT CAST(NULL::pg_ndistinct AS bytea);
SELECT CAST('[{"attributes": [1, 2], "ndistinct": 4}]'::pg_ndistinct AS bytea);
INSERT INTO gen_cast_bytea VALUES (NULL::pg_ndistinct) RETURNING c;
INSERT INTO gen_cast_bytea VALUES ('[{"attributes": [1, 2], "ndistinct": 4}]'::pg_ndistinct) RETURNING c;
-- pg_ndistinct -> text
SELECT CAST(NULL::pg_ndistinct AS text);
SELECT CAST('[{"attributes": [1, 2], "ndistinct": 4}]'::pg_ndistinct AS text);
INSERT INTO gen_cast_text VALUES (NULL::pg_ndistinct) RETURNING c;
INSERT INTO gen_cast_text VALUES ('[{"attributes": [1, 2], "ndistinct": 4}]'::pg_ndistinct) RETURNING c;
-- pg_node_tree -> text
SELECT CAST(NULL::pg_node_tree AS text);
INSERT INTO gen_cast_text VALUES (NULL::pg_node_tree) RETURNING c;
