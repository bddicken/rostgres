-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Casts by the category of the source type, bool (1 of 1): 33 statements.
-- From bool -> bpchar to bool -> varchar.
--@ errors unchecked

CREATE TEMP TABLE gen_cast_bpchar (c bpchar);
CREATE TEMP TABLE gen_cast_bpchar_3 (c bpchar(3));
CREATE TEMP TABLE gen_cast_text (c text);
CREATE TEMP TABLE gen_cast_varchar (c "varchar");
CREATE TEMP TABLE gen_cast_varchar_3 (c "varchar"(3));

-- bool -> bpchar
SELECT CAST(NULL::bool AS bpchar);
SELECT CAST('t'::bool AS bpchar);
SELECT CAST('f'::bool AS bpchar);
INSERT INTO gen_cast_bpchar VALUES (NULL::bool) RETURNING c;
INSERT INTO gen_cast_bpchar VALUES ('t'::bool) RETURNING c;
INSERT INTO gen_cast_bpchar VALUES ('f'::bool) RETURNING c;
SELECT CAST(NULL::bool AS bpchar(3));
SELECT CAST('t'::bool AS bpchar(3));
SELECT CAST('f'::bool AS bpchar(3));
INSERT INTO gen_cast_bpchar_3 VALUES (NULL::bool) RETURNING c;
INSERT INTO gen_cast_bpchar_3 VALUES ('t'::bool) RETURNING c;
INSERT INTO gen_cast_bpchar_3 VALUES ('f'::bool) RETURNING c;
-- bool -> int4
SELECT CAST(NULL::bool AS int4);
SELECT CAST('t'::bool AS int4);
SELECT CAST('f'::bool AS int4);
-- bool -> text
SELECT CAST(NULL::bool AS text);
SELECT CAST('t'::bool AS text);
SELECT CAST('f'::bool AS text);
INSERT INTO gen_cast_text VALUES (NULL::bool) RETURNING c;
INSERT INTO gen_cast_text VALUES ('t'::bool) RETURNING c;
INSERT INTO gen_cast_text VALUES ('f'::bool) RETURNING c;
-- bool -> varchar
SELECT CAST(NULL::bool AS "varchar");
SELECT CAST('t'::bool AS "varchar");
SELECT CAST('f'::bool AS "varchar");
INSERT INTO gen_cast_varchar VALUES (NULL::bool) RETURNING c;
INSERT INTO gen_cast_varchar VALUES ('t'::bool) RETURNING c;
INSERT INTO gen_cast_varchar VALUES ('f'::bool) RETURNING c;
SELECT CAST(NULL::bool AS "varchar"(3));
SELECT CAST('t'::bool AS "varchar"(3));
SELECT CAST('f'::bool AS "varchar"(3));
INSERT INTO gen_cast_varchar_3 VALUES (NULL::bool) RETURNING c;
INSERT INTO gen_cast_varchar_3 VALUES ('t'::bool) RETURNING c;
INSERT INTO gen_cast_varchar_3 VALUES ('f'::bool) RETURNING c;
