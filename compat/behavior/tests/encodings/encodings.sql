-- Character encodings: databases in eleven server encodings, sessions that
-- switch client_encoding through every encoding that converts, text that has
-- no equivalent on the other side, bytes that are not valid at all, the
-- conversion functions and catalog, string functions whose answers depend on
-- the encoding, the Unicode functions of a UTF8 database, and COPY with an
-- ENCODING of its own.
--
-- This file is UTF-8, and every session starts with client_encoding UTF8.
-- Bytes that are not UTF-8 are made by the server (escapes, decode, chr,
-- convert), or are UTF-8 bytes read by the server as another encoding once
-- client_encoding says so.  The runner shows result bytes as they arrive,
-- so what is compared is exactly what each server sent.
--
-- Weighted towards ported files: oracle_compat.c (upper/lower/initcap,
-- lpad/rpad, btrim, translate, repeat, ascii, chr), like.c and like_match.c,
-- varchar.c, name.c, quote.c, encode.c, genfile.c, cryptohashfuncs.c, and
-- the builtin, ICU and libc locale code.

-- Databases in other server encodings.  Locale C accepts every one of them.
CREATE DATABASE e_latin1 TEMPLATE template0 ENCODING LATIN1 LOCALE 'C';
CREATE DATABASE e_latin2 TEMPLATE template0 ENCODING 'LATIN2' LOCALE 'C';
CREATE DATABASE e_latin9 TEMPLATE template0 ENCODING 'iso-8859-15' LOCALE 'C';
CREATE DATABASE e_win1252 TEMPLATE template0 ENCODING WIN1252 LOCALE 'C';
CREATE DATABASE e_win1251 TEMPLATE template0 ENCODING 'win' LOCALE 'C';
CREATE DATABASE e_koi8r TEMPLATE template0 ENCODING KOI8R LOCALE 'C';
CREATE DATABASE e_eucjp TEMPLATE template0 ENCODING EUC_JP LOCALE 'C';
CREATE DATABASE e_euckr TEMPLATE template0 ENCODING EUC_KR LOCALE 'C';
CREATE DATABASE e_euccn TEMPLATE template0 ENCODING EUC_CN LOCALE 'C';
CREATE DATABASE e_euctw TEMPLATE template0 ENCODING EUC_TW LOCALE 'C';
CREATE DATABASE e_ascii TEMPLATE template0 ENCODING SQL_ASCII LOCALE 'C';

-- Refused: MULE_INTERNAL is gone in 19; client-only encodings; mismatches.
--@ error 42704
CREATE DATABASE e_mule TEMPLATE template0 ENCODING MULE_INTERNAL LOCALE 'C';
--@ error 42704
CREATE DATABASE e_sjis TEMPLATE template0 ENCODING SJIS LOCALE 'C';
--@ error 42704
CREATE DATABASE e_big5 TEMPLATE template0 ENCODING BIG5 LOCALE 'C';
--@ error 42704
CREATE DATABASE e_gbk TEMPLATE template0 ENCODING 'GBK' LOCALE 'C';
--@ error 42704
CREATE DATABASE e_uhc TEMPLATE template0 ENCODING UHC LOCALE 'C';
--@ error 42704
CREATE DATABASE e_gb18030 TEMPLATE template0 ENCODING GB18030 LOCALE 'C';
--@ error 42704
CREATE DATABASE e_johab TEMPLATE template0 ENCODING 40;
--@ error 42704
CREATE DATABASE e_nope TEMPLATE template0 ENCODING 'klingon';
--@ error 22023
CREATE DATABASE e_bad TEMPLATE template0 ENCODING LATIN1 LOCALE 'en_US.UTF-8';
--@ error 22023
CREATE DATABASE e_bad TEMPLATE template1 ENCODING LATIN1 LOCALE 'C';
--@ error 42809
CREATE DATABASE e_bad TEMPLATE template0 ENCODING LATIN1 LOCALE 'C'
    LOCALE_PROVIDER builtin BUILTIN_LOCALE 'C.UTF-8';
--@ error 22023
CREATE DATABASE e_bad TEMPLATE template0 ENCODING SQL_ASCII LOCALE 'C'
    LOCALE_PROVIDER icu ICU_LOCALE 'en';

SELECT datname, encoding, pg_encoding_to_char(encoding), datlocprovider, datcollate, datctype
FROM pg_database ORDER BY datname;

-- The encoding table itself.
SELECT i, pg_encoding_to_char(i), pg_encoding_max_length(i),
       pg_char_to_encoding(pg_encoding_to_char(i))
FROM generate_series(-1, 43) i ORDER BY i;
SELECT pg_char_to_encoding('latin1'), pg_char_to_encoding('UTF-8'), pg_char_to_encoding('Unicode'),
       pg_char_to_encoding('ShiftJIS'), pg_char_to_encoding('win'), pg_char_to_encoding('alt'),
       pg_char_to_encoding('koi8'), pg_char_to_encoding('mule_internal'), pg_char_to_encoding(''),
       getdatabaseencoding(), pg_client_encoding(), current_setting('server_encoding');

-- Text in many scripts, typed as UTF-8.
CREATE TABLE samples (id int PRIMARY KEY, script text NOT NULL, s text NOT NULL);
INSERT INTO samples VALUES
    (1, 'ascii', 'plain text'),
    (2, 'latin1', 'café naïve ÿ'),
    (3, 'euro', '€5 “quoted”'),
    (4, 'latin2', 'Łódź Šąż'),
    (5, 'cyrillic', 'Привет Ёжик'),
    (6, 'greek', 'Ωμέγα'),
    (7, 'japanese', '日本語カタカナ'),
    (8, 'halfwidth', 'ｶﾀｶﾅ'),
    (9, 'korean', '한국어'),
    (10, 'simplified', '简体中文'),
    (11, 'traditional', '繁體中文'),
    (12, 'astral', '😀 𠀋'),
    (13, 'combining', U&'e\0301 \0041\030A');
SELECT id, script, s, s::bytea, length(s), octet_length(s), bit_length(s), md5(s), hashtext(s)
FROM samples ORDER BY id;
SELECT id, s FROM samples ORDER BY s COLLATE "C", id;

-- Does a text fit an encoding?  Untranslatable characters say no.
CREATE FUNCTION fits(t text, enc name) RETURNS bool LANGUAGE plpgsql AS $$
BEGIN
    PERFORM convert_to(t, enc);
    RETURN true;
EXCEPTION WHEN untranslatable_character THEN
    RETURN false;
END $$;

-- Every sample in every encoding it fits, as the bytes it becomes.
SELECT e, id, convert_to(s, e)
FROM samples,
     unnest(ARRAY['LATIN1', 'LATIN2', 'LATIN9', 'WIN1250', 'WIN1252', 'WIN1251', 'KOI8R',
                  'KOI8U', 'WIN866', 'ISO_8859_5', 'ISO_8859_7', 'EUC_JP', 'EUC_JIS_2004',
                  'SJIS', 'SHIFT_JIS_2004', 'EUC_KR', 'UHC', 'JOHAB', 'EUC_CN', 'GBK',
                  'GB18030', 'EUC_TW', 'BIG5', 'SQL_ASCII']::name[]) e
WHERE id > 1 AND fits(s, e)
ORDER BY e, id;

-- convert, convert_from, convert_to across pairs.
SELECT convert('\xe9'::bytea, 'LATIN1', 'UTF8'), convert('\xa9b1'::bytea, 'LATIN2', 'WIN1250'),
       convert('\xc6fccbdc'::bytea, 'EUC_JP', 'SJIS'), convert('\x93fa967b'::bytea, 'SJIS', 'EUC_JP'),
       convert('\x8ea2a1a1'::bytea, 'EUC_TW', 'BIG5'), convert('\xa4a4'::bytea, 'BIG5', 'EUC_TW'),
       convert('\xf0e4'::bytea, 'KOI8R', 'WIN1251'), convert('\xf0e4'::bytea, 'KOI8R', 'WIN866'),
       convert('\xcfe0'::bytea, 'WIN1251', 'ISO_8859_5'), convert('\xe9'::bytea, 'LATIN1', 'LATIN1'),
       convert('\xc3a9'::bytea, 'UTF8', 'SQL_ASCII'), convert('\xc3a9'::bytea, 'SQL_ASCII', 'UTF8');
SELECT convert_from('\xe9'::bytea, 'LATIN1'), convert_from('\x80'::bytea, 'WIN1252'),
       convert_from('\xa4'::bytea, 'LATIN9'), convert_from('\x98'::bytea, 'KOI8R'),
       convert_from('\x8fb0a1'::bytea, 'EUC_JP'), convert_from('\x8ea2a1a2'::bytea, 'EUC_TW'),
       convert_from('\x95328337'::bytea, 'GB18030'), convert_from('\x87a0'::bytea, 'SHIFT_JIS_2004'),
       convert_to('Ґ', 'KOI8U'), convert_to('똠', 'UHC'), convert_to('한글', 'JOHAB');
--@ error 22P05
SELECT convert('\xa4'::bytea, 'LATIN9', 'UTF8') || convert_to('€', 'LATIN1');
--@ error 22P05
SELECT convert_from('\x81'::bytea, 'WIN1252');
--@ error 22P05
SELECT convert('\x98'::bytea, 'WIN1251', 'KOI8R');
--@ error 22P05
SELECT convert_to('😀', 'GBK');
--@ error 22P05
SELECT convert_to('ไทย', 'EUC_KR');
--@ error 42883
SELECT convert('\xa4'::bytea, 'LATIN9', 'LATIN1');
--@ error 22021
SELECT convert('\x81'::bytea, 'SJIS', 'UTF8');
--@ error 22021
SELECT convert('\xff'::bytea, 'EUC_JP', 'SJIS');
--@ error 22021
SELECT convert_from('\x8ea2'::bytea, 'EUC_TW');
--@ error 22021
SELECT convert('\xff'::bytea, 'SQL_ASCII', 'UTF8');
--@ error 22021
SELECT convert_from('\x4100'::bytea, 'LATIN1');
--@ error 22023
SELECT convert_to('x', 'MULE_INTERNAL');
--@ error 22023
SELECT convert_from('\x41'::bytea, 'klingon');

-- Bytes that are not UTF-8.
SELECT E'\xC3\xA9', E'\303\251', E'\\000', U&'\00E9', E'\u00e9', E'\U0001F600', U&'\D83D\DE00';
--@ error 22021
SELECT E'\xC3';
--@ error 22021
SELECT 'x' || E'\xe2\x82';
--@ error 22021
SELECT E'\xc0\xaf';
--@ error 22021
SELECT E'\xed\xa0\x80';
--@ error 22021
SELECT E'\xf4\x90\x80\x80';
--@ error 22021
SELECT E'\000';
--@ error 54000
SELECT chr(0);
--@ error 42601
SELECT U&'\0000';
--@ error 42601
SELECT E'\u0000';
--@ error 42601
SELECT U&'\D800x';
--@ error 42601
SELECT U&'\+110000';
--@ error 22021
SELECT convert_from('\x41e282'::bytea, 'UTF8');
--@ error 22021
SELECT convert_from(decode(E'a\\000b', 'escape'), 'UTF8');
SELECT decode(E'a\\000b\\351', 'escape'), encode('\x00e9ff'::bytea, 'escape'),
       encode(convert_to('日本', 'EUC_JP'), 'escape'), encode(convert_to('日本', 'SJIS'), 'base64');
SELECT chr(233)::bytea, chr(1114111)::bytea, chr(128512), ascii('😀'), ascii('é'), to_hex(ascii('€'));
--@ error 54000
SELECT chr(55296);
--@ error 54000
SELECT chr(1114112);

-- Conversions in the catalog, and ones of our own.
SELECT conname, pg_encoding_to_char(conforencoding) AS f, pg_encoding_to_char(contoencoding) AS t,
       condefault, conproc
FROM pg_conversion
WHERE conforencoding IN (pg_char_to_encoding('KOI8R'), pg_char_to_encoding('SJIS'), pg_char_to_encoding('EUC_TW'))
   OR contoencoding = pg_char_to_encoding('LATIN1')
ORDER BY conname, connamespace;
CREATE SCHEMA conv;
CREATE CONVERSION conv.l1_u8 FOR 'LATIN1' TO 'UTF8' FROM iso8859_1_to_utf8;
CREATE DEFAULT CONVERSION conv.l1_u8_default FOR 'LATIN1' TO 'UTF8' FROM iso8859_1_to_utf8;
--@ error 42710
CREATE DEFAULT CONVERSION conv.l1_u8_again FOR 'LATIN1' TO 'UTF8' FROM iso8859_1_to_utf8;
--@ error 42710
CREATE CONVERSION conv.l1_u8 FOR 'LATIN1' TO 'UTF8' FROM iso8859_1_to_utf8;
--@ error XX000
CREATE CONVERSION conv.wrong FOR 'LATIN2' TO 'UTF8' FROM iso8859_1_to_utf8;
--@ error 42704
CREATE CONVERSION conv.wrong FOR 'klingon' TO 'UTF8' FROM iso8859_1_to_utf8;
--@ error 42883
CREATE CONVERSION conv.wrong FOR 'LATIN1' TO 'UTF8' FROM no_such_function;
CREATE CONVERSION conv.u8_koi FOR 'UTF8' TO 'KOI8R' FROM utf8_to_koi8r;
ALTER CONVERSION conv.l1_u8 RENAME TO l1_u8_plain;
COMMENT ON CONVERSION conv.u8_koi IS 'Cyrillic';
SELECT n.nspname, conname, pg_encoding_to_char(conforencoding), pg_encoding_to_char(contoencoding),
       condefault, conproc, pg_conversion_is_visible(c.oid), obj_description(c.oid, 'pg_conversion')
FROM pg_conversion c JOIN pg_namespace n ON n.oid = connamespace
WHERE nspname = 'conv' OR conname IN ('iso_8859_1_to_utf8', 'utf8_to_koi8_r')
ORDER BY nspname, conname;
-- The default conversion is looked up along the search path.
SET search_path = conv, pg_catalog, public;
SELECT convert('\xe9'::bytea, 'LATIN1', 'UTF8'), convert_to('Ёж', 'KOI8R'), (SELECT pg_conversion_is_visible(oid) FROM pg_conversion WHERE conname = 'l1_u8_default');
RESET search_path;
DROP CONVERSION conv.u8_koi;
--@ error 42704
DROP CONVERSION conv.u8_koi;
DROP CONVERSION IF EXISTS conv.u8_koi;

-- Unicode in a UTF8 database.
SELECT normalize(U&'e\0301', NFC)::bytea, normalize('é', NFD)::bytea, normalize('ﬁ①Å', NFKC),
       normalize('ﬁ①Å', NFKD)::bytea, normalize(U&'\0041\030A\0301'),
       U&'e\0301' IS NFC NORMALIZED, U&'e\0301' IS NFD NORMALIZED, 'ﬁ' IS NFKC NORMALIZED,
       'ﬁ' IS NOT NFKD NORMALIZED, '😀' IS NFC NORMALIZED;
SELECT unicode_assigned(U&'\+0E0080'), unicode_assigned('a😀'), unicode_assigned(U&'\+10FFFF'),
       unistr('d\0061t\+000061 \U0001F600 \u00e9 \\'), U&'d!0061t!+000061' UESCAPE '!',
       U&"d\00e9j\00E0" FROM (VALUES (1)) AS v("déjà");
--@ error 42601
SELECT unistr('\D800');
--@ error 42601
SELECT unistr('\xyz');
--@ error 42601
SELECT U&'x' UESCAPE '+';
SELECT length(s), octet_length(s), reverse(s), left(s, 1), right(s, -1), substring(s FROM 2 FOR 2),
       position(U&'\030A' IN s), upper(s), s::varchar(3)
FROM samples WHERE id = 13;
SELECT left('😀😁😂', 2), right('😀😁😂', -1), substring('😀😁😂' FROM 2 FOR 1), position('😂' IN '😀😁😂'),
       overlay('😀😁😂' PLACING 'é' FROM 2 FOR 1), lpad('é', 5, '😀'), rpad('日本', 1), translate('日本語', '本語', 'ほ'),
       repeat('é', 3), btrim('ééxéé', 'é'), ltrim('😀😀x', '😀'), split_part('a€b€c', '€', 2), strpos('a€b', 'b');
SELECT '日本語' ~ '^.本.$', '日本語' ~ '^[本日語]+$', regexp_replace('日本語日本', '本', 'X', 'g'),
       'ÉCOLE' ~* 'école', '😀' ~ '^.$', '😀' ~ '^[😀-😂]$', '日本語' SIMILAR TO '_本%',
       'café' ILIKE 'CAFÉ', 'café' LIKE 'caf_', '日本語' LIKE '_本_', 'a_b' LIKE 'a§_b' ESCAPE '§',
       'a§b' LIKE 'a§_' ESCAPE '§', 'ÅNGSTRÖM' ILIKE 'ångström' COLLATE "und-x-icu";
--@ error 22025
SELECT 'x' LIKE 'x' ESCAPE '§§';
-- Case mapping: C, builtin, ICU.
SELECT upper('straße ǆ ﬁ' COLLATE "C"), upper('straße ǆ ﬁ' COLLATE pg_c_utf8),
       upper('straße ǆ ﬁ' COLLATE pg_unicode_fast), upper('straße ǆ ﬁ' COLLATE "de-x-icu"),
       lower('ΣΑΣ ΟΔΟΣ' COLLATE pg_c_utf8), lower('ΣΑΣ ΟΔΟΣ' COLLATE pg_unicode_fast),
       lower('ΣΑΣ ΟΔΟΣ' COLLATE "el-x-icu"), lower('ΣΑΣ ΟΔΟΣ' COLLATE "C");
SELECT upper('istanbul' COLLATE "tr-x-icu"), lower('İSTANBUL ITIR' COLLATE "tr-x-icu"),
       lower('İSTANBUL ITIR' COLLATE "und-x-icu")::bytea, lower('İ' COLLATE pg_unicode_fast)::bytea,
       lower('İ' COLLATE pg_c_utf8)::bytea, upper('ı' COLLATE pg_c_utf8);
SELECT initcap('ǆemal ßtraße o''neil' COLLATE pg_unicode_fast), initcap('ǆemal ßtraße o''neil' COLLATE pg_c_utf8),
       initcap('ǆemal ßtraße' COLLATE "und-x-icu"), initcap('élan ÿes' COLLATE "C"),
       casefold('Straße ΣΑΣ İ' COLLATE pg_unicode_fast), casefold('Straße ΣΑΣ İ' COLLATE pg_c_utf8),
       casefold('Straße ΣΑΣ İ' COLLATE "und-x-icu"), casefold('Straße' COLLATE "C");
-- Lengths are characters, identifiers are bytes.
CREATE TABLE lim (id int PRIMARY KEY, v varchar(3), c char(4));
INSERT INTO lim VALUES (1, '日本語', '😀'), (2, U&'e\0301x', 'éé');
--@ error 22001
INSERT INTO lim VALUES (3, '日本語x', NULL);
--@ error 22001
INSERT INTO lim VALUES (3, NULL, '😀😀😀😀😀');
SELECT id, v, octet_length(v), c, octet_length(c), c::bytea, length(c), '日本語日本'::varchar(2),
       '😀😀😀😀😀'::char(2)
FROM lim ORDER BY id;
CREATE TABLE éééééééééééééééééééééééééééééééééééééééé (x int);
CREATE TABLE "😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀" (x int);
SELECT relname, octet_length(relname::text), length(relname::text)
FROM pg_class WHERE relname ~ '^(é|😀)' ORDER BY relname;
SELECT repeat('é', 40)::name, octet_length(repeat('€', 30)::name::text), quote_ident('Grüße'),
       quote_ident('grüße'), quote_literal('l''été'), quote_nullable('日本'),
       format('%I = %L', 'Größe', 'naïve'), format('%-6s|%6s|', 'é', '日本');

-- A second session switches client_encoding through every encoding that
-- converts from UTF8.  Each change is reported in a ParameterStatus.
--@ session cli
SELECT pg_client_encoding(), current_setting('client_encoding');
SET client_encoding = 'LATIN1';
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
--@ error 22P05
SELECT s FROM samples WHERE id = 5;
-- UTF-8 typed while the server reads LATIN1: two characters each.
SELECT 'é' AS typed, 'é'::bytea, length('é'), upper('é');
--@ bind 'café'
SELECT $1::text AS p, $1::bytea, length($1);
-- An error message that cannot be converted becomes another error.
--@ error 22P05
SELECT (SELECT s FROM samples WHERE id = 5)::int;
--@ error 22P05
DO $$ BEGIN RAISE NOTICE '%', (SELECT s FROM samples WHERE id = 3); END $$;
DO $$ BEGIN RAISE NOTICE '% / %', (SELECT s FROM samples WHERE id = 2), 'é'; END $$;
SET NAMES 'LATIN2';
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
SET client_encoding TO 'latin9';
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
SET client_encoding = WIN1252;
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
SET client_encoding = 'WIN1251';
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
SET client_encoding = 'KOI8R';
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
-- UTF-8 read as KOI8R.
SELECT 'Привет'::bytea, length('Привет');
SET client_encoding = 'KOI8U';
SELECT id, s FROM samples WHERE id = 5;
SET client_encoding = 'WIN866';
SELECT id, s FROM samples WHERE id = 5;
SET client_encoding = 'ISO_8859_5';
SELECT id, s FROM samples WHERE id = 5;
SET client_encoding = 'ISO_8859_7';
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
SET client_encoding = 'EUC_JP';
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
--@ error 22021
SELECT 'Ā';
--@ error 22021
--@ bind 'Ā'
SELECT $1::text;
SET client_encoding = 'EUC_JIS_2004';
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
SET client_encoding = 'SJIS';
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
-- UTF-8 read as SJIS: half-width katakana and kanji.
SELECT 'é'::bytea, '日本'::bytea, length('日本');
--@ error 22021
SELECT 'Ā';
--@ bind 'é'
SELECT $1::text, $1::bytea;
SET client_encoding = 'SHIFT_JIS_2004';
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
SET client_encoding = 'EUC_KR';
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
SET client_encoding = 'UHC';
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
--@ error 22P05
SELECT '日本';
SET client_encoding = 'JOHAB';
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
--@ error 22021
SELECT '日本';
SET client_encoding = 'EUC_CN';
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
SET client_encoding = 'GBK';
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
SELECT 'Привет'::bytea;
SET client_encoding = 'GB18030';
SELECT id, s FROM samples ORDER BY id;
SET client_encoding = 'EUC_TW';
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
--@ error 22P05
SELECT 'é';
SET client_encoding = 'BIG5';
SELECT id, s FROM samples WHERE fits(s, pg_client_encoding()) ORDER BY id;
-- SQL_ASCII as client encoding: no conversion at all.
SET client_encoding = 'SQL_ASCII';
SELECT id, s FROM samples ORDER BY id;
SET client_encoding = 'Unicode';
BEGIN;
SET LOCAL client_encoding = 'LATIN1';
SELECT pg_client_encoding(), s FROM samples WHERE id = 2;
ROLLBACK;
SELECT pg_client_encoding(), set_config('client_encoding', 'WIN1251', false);
SELECT s FROM samples WHERE id = 5;
RESET client_encoding;
SHOW client_encoding;
SET client_encoding = 'KOI8R';
SET client_encoding TO DEFAULT;
--@ error 22023
SET client_encoding = 'MULE_INTERNAL';
--@ error 22023
SET client_encoding = 'klingon';

-- COPY with an ENCODING of its own, to the client and to files.
COPY (SELECT id, s FROM samples WHERE id IN (2, 5) ORDER BY id) TO STDOUT;
COPY (SELECT id, s FROM samples WHERE id IN (1, 5) ORDER BY id) TO STDOUT (ENCODING 'WIN1251');
COPY (SELECT id, s FROM samples ORDER BY id) TO STDOUT (FORMAT csv, ENCODING 'GB18030');
--@ error 22P05
COPY (SELECT id, s FROM samples WHERE id IN (2, 3) ORDER BY id) TO STDOUT (ENCODING 'LATIN1');
CREATE TABLE back (id int, src text, s text);
COPY back (id, s) FROM STDIN (ENCODING 'LATIN1');
1	café
\.
--@ error 22021
COPY back (id, s) FROM STDIN (ENCODING 'EUC_JP');
2	Ā
\.
SET client_encoding = 'LATIN1';
COPY back (id, s) FROM STDIN;
3	naïve
\.
COPY (SELECT id, s FROM samples WHERE id IN (2, 4) ORDER BY id) TO STDOUT (ENCODING 'UTF8');
RESET client_encoding;
COPY (SELECT id, s FROM samples WHERE id IN (1, 7, 8) ORDER BY id) TO '@RUN@/sjis.txt' (ENCODING 'SJIS');
SELECT pg_read_binary_file('@RUN@/sjis.txt');
--@ error 22021
SELECT pg_read_file('@RUN@/sjis.txt');
COPY back (id, s) FROM '@RUN@/sjis.txt' (ENCODING 'SJIS');
UPDATE back SET src = 'sjis' WHERE src IS NULL AND id > 3;
COPY back (id, s) FROM '@RUN@/sjis.txt' (ENCODING 'LATIN1');
UPDATE back SET src = 'latin1' WHERE src IS NULL AND id > 3;
--@ error 22021
COPY back (id, s) FROM '@RUN@/sjis.txt' (ENCODING 'UTF8');
COPY (SELECT id, s FROM samples WHERE id IN (2, 3) ORDER BY id) TO '@RUN@/w1252.csv' (FORMAT csv, HEADER, ENCODING 'WIN1252');
SELECT pg_read_binary_file('@RUN@/w1252.csv');
COPY back (id, s) FROM '@RUN@/w1252.csv' (FORMAT csv, HEADER, ENCODING 'WIN1252');
SELECT id, src, s, s::bytea, length(s) FROM back ORDER BY id, src NULLS FIRST, back.s;

-- LATIN1: one byte per character, ICU maps the rest of Latin-1.
--@ session l1 dbname=e_latin1
SELECT getdatabaseencoding(), pg_client_encoding(), current_setting('server_encoding');
CREATE TABLE w (id int PRIMARY KEY, s text NOT NULL, v varchar(5), c char(4));
INSERT INTO w (id, s) VALUES (1, 'café'), (2, 'Ångström'), (3, 'naïve'), (4, 'ÿes'),
    (5, 'zebra'), (6, 'Éclair'), (7, '£½¤ ß'), (8, 'Zürich');
SELECT id, s, s::bytea, convert_to(s, 'UTF8'), length(s), octet_length(s), bit_length(s), md5(s), hashtext(s)
FROM w ORDER BY w.s, id;
SELECT id, upper(s), lower(s), initcap(s), reverse(s), substring(s FROM 2 FOR 3), left(s, 2), right(s, 2),
       position('é' IN s), overlay(s PLACING 'ø' FROM 2 FOR 1), lpad(s, 9, 'é'), rpad(s, 9, 'ß'),
       translate(s, 'éåïÿ', 'eai'), repeat(left(s, 1), 3), ascii(s), to_hex(ascii(s)), btrim(s, 'éÿs')
FROM w ORDER BY id;
SELECT id, s LIKE '_af_', s ILIKE 'CAFÉ', s ILIKE '%ü%', s ~ '^[[:alpha:]]+$', s ~* 'ÅNG', s ~ '^[à-ÿ]',
       regexp_replace(s, '[^a-z]', '*', 'g'), s SIMILAR TO '%[éï]%',
       upper(s COLLATE "und-x-icu"), lower(s COLLATE "und-x-icu"), s ILIKE 'ÅNGSTRÖM' COLLATE "und-x-icu"
FROM w ORDER BY id;
SELECT chr(233), chr(255), chr(163)::bytea, ascii(chr(200)), quote_ident('Ünï'), quote_literal('l''été'),
       format('%I = %L', 'Größe', 'naïve'), md5('é'), sha256(convert_to('é', 'LATIN1'));
--@ error 54000
SELECT chr(256);
--@ error 42704
SELECT upper('é' COLLATE pg_c_utf8);
--@ error 22P05
INSERT INTO w (id, s) VALUES (9, 'Привет');
--@ error 22P05
INSERT INTO w (id, s) VALUES (9, '€');
INSERT INTO w (id, s, v, c) VALUES (10, 'limits', 'ééééé', 'àà');
--@ error 22001
INSERT INTO w (id, s, v) VALUES (11, 'limits', 'éééééé');
SELECT id, v, octet_length(v), c, octet_length(c), 'ééééééé'::varchar(5), 'ÿÿÿÿÿÿ'::char(3) FROM w WHERE id = 10;
CREATE TABLE éééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééé (x int);
CREATE TABLE ÉCOLE (x int);
CREATE TABLE "ÉCOLE" (x int);
SELECT relname, relname::text::bytea, octet_length(relname::text) FROM pg_class
WHERE relkind = 'r' AND relnamespace = 'public'::regnamespace ORDER BY pg_class.relname;
SELECT convert_from('\xc3a9', 'UTF8'), convert_to('é', 'UTF8'), convert('\xe9'::bytea, 'LATIN1', 'UTF8');
--@ error 22P05
SELECT convert_from('\xe282ac', 'UTF8');
--@ error 0A000
SET client_encoding = 'EUC_JP';
--@ error 0A000
SET client_encoding = 'WIN1252';
SET client_encoding = 'LATIN1';
SELECT id, s FROM w ORDER BY id;
SELECT 'é' AS typed, length('é'), 'é'::bytea;
--@ bind 'café'
INSERT INTO w (id, s) VALUES (12, $1) RETURNING s, s::bytea, length(s);
SET client_encoding = 'SQL_ASCII';
SELECT id, s FROM w ORDER BY id;
RESET client_encoding;
COPY w (id, s) TO STDOUT;
COPY w (id, s) TO STDOUT (ENCODING 'LATIN1');
COPY w (id, s) FROM STDIN (ENCODING 'LATIN1');
20	read as LATIN1: é
\.
--@ error 42883
COPY w (id, s) TO STDOUT (ENCODING 'WIN1252');
SELECT id, s, s::bytea FROM w WHERE id >= 12 ORDER BY id;

-- LATIN2, with WIN1250 as a client encoding.
--@ session l2 dbname=e_latin2
CREATE TABLE w (id int PRIMARY KEY, s text);
INSERT INTO w VALUES (1, 'Łódź'), (2, 'Žluťoučký kůň'), (3, 'Kraków'), (4, 'őrült'), (5, 'Šąż');
SELECT id, s, s::bytea, length(s), upper(s), lower(s), md5(s), s ILIKE 'ŁÓDŹ', upper(s COLLATE "und-x-icu")
FROM w ORDER BY w.s, id;
--@ error 22P05
INSERT INTO w VALUES (6, 'mañana');
SET client_encoding = 'WIN1250';
SELECT id, s, convert_to(s, 'WIN1250') FROM w ORDER BY id;
--@ error 0A000
SET client_encoding = 'LATIN1';

-- LATIN9: the euro sign where LATIN1 has the currency sign.
--@ session l9 dbname=e_latin9
SELECT getdatabaseencoding(), chr(164), chr(189), ascii('€'), convert_to('€Œš', 'UTF8');
CREATE TABLE w (id int PRIMARY KEY, s text);
INSERT INTO w VALUES (1, '€ 5'), (2, 'Œuvre'), (3, 'Šarlota'), (4, 'žena');
SELECT id, s, s::bytea, upper(s), lower(s COLLATE "und-x-icu"), upper(s COLLATE "und-x-icu") FROM w ORDER BY w.s, id;
--@ error 22P05
INSERT INTO w VALUES (5, '½');

-- WIN1252: bytes 0x80-0x9f are characters, some of them undefined.
--@ session w52 dbname=e_win1252
CREATE TABLE w (id int PRIMARY KEY, s text);
INSERT INTO w VALUES (1, '€ “quoted” …'), (2, 'café'), (3, E'undefined \x81 byte'), (4, 'Œ œ Ÿ');
SELECT id, s::bytea, length(s), upper(s), lower(s), initcap(s) FROM w WHERE id <> 3 ORDER BY w.s, id;
--@ error 22P05
SELECT s FROM w WHERE id = 3;
SET client_encoding = 'WIN1252';
SELECT id, s FROM w ORDER BY id;
RESET client_encoding;

-- WIN1251 and KOI8R: the same Cyrillic, ordered differently by byte.
--@ session w51 dbname=e_win1251
CREATE TABLE w (id int PRIMARY KEY, s text);
INSERT INTO w VALUES (1, 'Привет'), (2, 'Ёжик'), (3, 'яблоко'), (4, 'цена'), (5, 'дом'), (6, '№ 5');
SELECT id, s, s::bytea, upper(s), lower(s), upper(s COLLATE "und-x-icu"), length(s), md5(s)
FROM w ORDER BY w.s, id;
--@ error 22P05
INSERT INTO w VALUES (7, 'é');
SET client_encoding = 'KOI8R';
--@ error 22P05
SELECT id, s FROM w ORDER BY id;
SELECT id, s FROM w WHERE id < 6 ORDER BY id;
SET client_encoding = 'WIN866';
SELECT id, s FROM w WHERE id < 6 ORDER BY id;
SET client_encoding = 'ISO_8859_5';
SELECT id, s FROM w WHERE id < 6 ORDER BY id;

--@ session koi dbname=e_koi8r
CREATE TABLE w (id int PRIMARY KEY, s text);
INSERT INTO w VALUES (1, 'Привет'), (2, 'Ёжик'), (3, 'яблоко'), (4, 'цена'), (5, 'дом');
SELECT id, s, s::bytea, s ~ '^[а-я]', md5(s), hashtext(s) FROM w ORDER BY w.s, id;
SET client_encoding = 'WIN1251';
SELECT id, s FROM w ORDER BY id;
--@ error 0A000
SET client_encoding = 'KOI8U';

-- EUC_JP: two and three bytes per character, and the string functions.
--@ session jp dbname=e_eucjp
CREATE TABLE w (id int PRIMARY KEY, s text NOT NULL, v varchar(3), c char(4));
INSERT INTO w (id, s) VALUES (1, '日本語'), (2, 'カタカナ'), (3, 'ｶﾀｶﾅ'), (4, '丂'), (5, 'abc日'), (6, 'ａｂｃ');
SELECT id, s, s::bytea, length(s), octet_length(s), md5(s), hashtext(s), upper(s), lower(s), initcap(s)
FROM w ORDER BY w.s, id;
SELECT id, reverse(s), substring(s FROM 2 FOR 2), left(s, 1), right(s, 2), position('タ' IN s),
       overlay(s PLACING 'ｶﾀ' FROM 2 FOR 1), lpad(s, 6, '日'), rpad(s, 2), translate(s, '本ｶ', 'ﾎ'),
       repeat(s, 2), btrim(s, '日語'), s LIKE '_本_', s LIKE '%ﾅ', s ILIKE 'ABC%', s ~ '^.{3}$',
       s ~ '^[日-本]+$', regexp_replace(s, '[タカ]', '*', 'g'), s SIMILAR TO '%(本|ﾀ)%'
FROM w ORDER BY id;
--@ error 2201B
SELECT '日本語' ~ '[日-語]';
--@ error 54000
SELECT chr(200);
--@ error 54000
SELECT ascii('日');
SELECT chr(127)::bytea, ascii('a'), to_hex(get_byte(convert_to('日', 'EUC_JP'), 0));
UPDATE w SET v = s, c = s WHERE id IN (1, 4, 6);
--@ error 22001
UPDATE w SET v = s WHERE id = 5;
SELECT id, v, c, octet_length(c), c::bytea, '日本語日本'::varchar(2) FROM w WHERE v IS NOT NULL ORDER BY id;
--@ error 22P05
INSERT INTO w (id, s) VALUES (7, '한국어');
CREATE TABLE 日日日日日日日日日日日日日日日日日日日日日日日日日日日日日日日日 (x int);
SELECT relname, octet_length(relname::text), length(relname::text), quote_ident(relname), format('%I', relname)
FROM pg_class WHERE relkind = 'r' AND relnamespace = 'public'::regnamespace ORDER BY relname;
SET client_encoding = 'SJIS';
SELECT id, s FROM w ORDER BY id;
INSERT INTO w (id, s) VALUES (8, 'é') RETURNING s, s::bytea, length(s);
--@ error 0A000
SET client_encoding = 'LATIN1';
--@ error 0A000
SET client_encoding = 'SHIFT_JIS_2004';
RESET client_encoding;
COPY w (id, s) TO STDOUT (ENCODING 'SJIS');

-- EUC_KR, EUC_CN, EUC_TW.
--@ session kr dbname=e_euckr
CREATE TABLE w (id int PRIMARY KEY, s text);
INSERT INTO w VALUES (1, '한국어'), (2, '漢字'), (3, 'カナ'), (4, 'Ωmega');
SELECT id, s, s::bytea, length(s), upper(s), lower(s), md5(s), s LIKE '한__' FROM w ORDER BY w.s, id;
--@ error 22P05
INSERT INTO w VALUES (5, '똠');
--@ error 0A000
SET client_encoding = 'UHC';

--@ session cn dbname=e_euccn
CREATE TABLE w (id int PRIMARY KEY, s text);
INSERT INTO w VALUES (1, '简体中文'), (2, 'ａｂｃ'), (3, '中'), (4, 'Привет');
SELECT id, s, s::bytea, length(s), reverse(s), upper(s), md5(s) FROM w ORDER BY w.s, id;
--@ error 22P05
INSERT INTO w VALUES (5, '繁體');
--@ error 0A000
SET client_encoding = 'GB18030';

--@ session tw dbname=e_euctw
CREATE TABLE w (id int PRIMARY KEY, s text);
INSERT INTO w VALUES (1, '繁體中文'), (2, '乂乜'), (3, '中');
SELECT id, s, s::bytea, length(s), octet_length(s), reverse(s), substring(s FROM 2), md5(s) FROM w ORDER BY w.s, id;
--@ error 22P05
INSERT INTO w VALUES (4, '简');
SET client_encoding = 'BIG5';
SELECT id, s FROM w ORDER BY id;

-- SQL_ASCII: bytes are stored as they come, and a character is a byte.
--@ session asc dbname=e_ascii
CREATE TABLE w (id int PRIMARY KEY, s text, v varchar(4));
INSERT INTO w (id, s) VALUES (1, '日本語'), (2, 'café'), (3, 'plain');
SELECT id, s, s::bytea, length(s), octet_length(s), upper(s), reverse(s)::bytea, left(s, 2)::bytea,
       s::varchar(4)::bytea, s LIKE '___', md5(s), hashtext(s)
FROM w ORDER BY w.s, id;
--@ error 22001
INSERT INTO w (id, v) VALUES (4, '日本');
SELECT chr(200)::bytea, ascii('é'), convert_to('日', 'LATIN1'), convert_from('\xe697a5'::bytea, 'UTF8')::bytea;
--@ error 22021
SELECT E'\xff';
--@ error 42704
SELECT upper('é' COLLATE "und-x-icu");
SET client_encoding = 'SQL_ASCII';
INSERT INTO w (id, s) VALUES (5, E'\xff\xfe raw') RETURNING s, s::bytea, length(s);
SET client_encoding = 'LATIN1';
SELECT id, s FROM w ORDER BY id;
SET client_encoding = 'SJIS';
SELECT 'ascii only';
--@ error 22021
SELECT 'é';
RESET client_encoding;
--@ error 22021
SELECT id, s FROM w ORDER BY id;
SELECT id, s FROM w WHERE id < 5 ORDER BY id;
