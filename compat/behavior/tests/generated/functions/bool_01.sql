-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Functions by the category of the first argument, bool (1 of 1): 165 statements.
-- From booland_statefunc(bool, bool) to text(bool).
--@ errors unchecked

-- booland_statefunc(bool, bool)
SELECT pg_catalog.booland_statefunc(NULL::bool, NULL::bool);
SELECT pg_catalog.booland_statefunc(NULL::bool, 't'::bool);
SELECT pg_catalog.booland_statefunc(NULL::bool, 'f'::bool);
SELECT pg_catalog.booland_statefunc('t'::bool, NULL::bool);
SELECT pg_catalog.booland_statefunc('t'::bool, 't'::bool);
SELECT pg_catalog.booland_statefunc('t'::bool, 'f'::bool);
SELECT pg_catalog.booland_statefunc('f'::bool, NULL::bool);
SELECT pg_catalog.booland_statefunc('f'::bool, 't'::bool);
SELECT pg_catalog.booland_statefunc('f'::bool, 'f'::bool);
-- booleq(bool, bool)
SELECT pg_catalog.booleq(NULL::bool, NULL::bool);
SELECT pg_catalog.booleq(NULL::bool, 't'::bool);
SELECT pg_catalog.booleq(NULL::bool, 'f'::bool);
SELECT pg_catalog.booleq('t'::bool, NULL::bool);
SELECT pg_catalog.booleq('t'::bool, 't'::bool);
SELECT pg_catalog.booleq('t'::bool, 'f'::bool);
SELECT pg_catalog.booleq('f'::bool, NULL::bool);
SELECT pg_catalog.booleq('f'::bool, 't'::bool);
SELECT pg_catalog.booleq('f'::bool, 'f'::bool);
-- boolge(bool, bool)
SELECT pg_catalog.boolge(NULL::bool, NULL::bool);
SELECT pg_catalog.boolge(NULL::bool, 't'::bool);
SELECT pg_catalog.boolge(NULL::bool, 'f'::bool);
SELECT pg_catalog.boolge('t'::bool, NULL::bool);
SELECT pg_catalog.boolge('t'::bool, 't'::bool);
SELECT pg_catalog.boolge('t'::bool, 'f'::bool);
SELECT pg_catalog.boolge('f'::bool, NULL::bool);
SELECT pg_catalog.boolge('f'::bool, 't'::bool);
SELECT pg_catalog.boolge('f'::bool, 'f'::bool);
-- boolgt(bool, bool)
SELECT pg_catalog.boolgt(NULL::bool, NULL::bool);
SELECT pg_catalog.boolgt(NULL::bool, 't'::bool);
SELECT pg_catalog.boolgt(NULL::bool, 'f'::bool);
SELECT pg_catalog.boolgt('t'::bool, NULL::bool);
SELECT pg_catalog.boolgt('t'::bool, 't'::bool);
SELECT pg_catalog.boolgt('t'::bool, 'f'::bool);
SELECT pg_catalog.boolgt('f'::bool, NULL::bool);
SELECT pg_catalog.boolgt('f'::bool, 't'::bool);
SELECT pg_catalog.boolgt('f'::bool, 'f'::bool);
-- boolle(bool, bool)
SELECT pg_catalog.boolle(NULL::bool, NULL::bool);
SELECT pg_catalog.boolle(NULL::bool, 't'::bool);
SELECT pg_catalog.boolle(NULL::bool, 'f'::bool);
SELECT pg_catalog.boolle('t'::bool, NULL::bool);
SELECT pg_catalog.boolle('t'::bool, 't'::bool);
SELECT pg_catalog.boolle('t'::bool, 'f'::bool);
SELECT pg_catalog.boolle('f'::bool, NULL::bool);
SELECT pg_catalog.boolle('f'::bool, 't'::bool);
SELECT pg_catalog.boolle('f'::bool, 'f'::bool);
-- boollt(bool, bool)
SELECT pg_catalog.boollt(NULL::bool, NULL::bool);
SELECT pg_catalog.boollt(NULL::bool, 't'::bool);
SELECT pg_catalog.boollt(NULL::bool, 'f'::bool);
SELECT pg_catalog.boollt('t'::bool, NULL::bool);
SELECT pg_catalog.boollt('t'::bool, 't'::bool);
SELECT pg_catalog.boollt('t'::bool, 'f'::bool);
SELECT pg_catalog.boollt('f'::bool, NULL::bool);
SELECT pg_catalog.boollt('f'::bool, 't'::bool);
SELECT pg_catalog.boollt('f'::bool, 'f'::bool);
-- boolne(bool, bool)
SELECT pg_catalog.boolne(NULL::bool, NULL::bool);
SELECT pg_catalog.boolne(NULL::bool, 't'::bool);
SELECT pg_catalog.boolne(NULL::bool, 'f'::bool);
SELECT pg_catalog.boolne('t'::bool, NULL::bool);
SELECT pg_catalog.boolne('t'::bool, 't'::bool);
SELECT pg_catalog.boolne('t'::bool, 'f'::bool);
SELECT pg_catalog.boolne('f'::bool, NULL::bool);
SELECT pg_catalog.boolne('f'::bool, 't'::bool);
SELECT pg_catalog.boolne('f'::bool, 'f'::bool);
-- boolor_statefunc(bool, bool)
SELECT pg_catalog.boolor_statefunc(NULL::bool, NULL::bool);
SELECT pg_catalog.boolor_statefunc(NULL::bool, 't'::bool);
SELECT pg_catalog.boolor_statefunc(NULL::bool, 'f'::bool);
SELECT pg_catalog.boolor_statefunc('t'::bool, NULL::bool);
SELECT pg_catalog.boolor_statefunc('t'::bool, 't'::bool);
SELECT pg_catalog.boolor_statefunc('t'::bool, 'f'::bool);
SELECT pg_catalog.boolor_statefunc('f'::bool, NULL::bool);
SELECT pg_catalog.boolor_statefunc('f'::bool, 't'::bool);
SELECT pg_catalog.boolor_statefunc('f'::bool, 'f'::bool);
-- boolout(bool)
SELECT pg_catalog.boolout(NULL::bool);
SELECT pg_catalog.boolout('t'::bool);
SELECT pg_catalog.boolout('f'::bool);
-- boolsend(bool)
SELECT pg_catalog.boolsend(NULL::bool);
SELECT pg_catalog.boolsend('t'::bool);
SELECT pg_catalog.boolsend('f'::bool);
-- btboolcmp(bool, bool)
SELECT pg_catalog.btboolcmp(NULL::bool, NULL::bool);
SELECT pg_catalog.btboolcmp(NULL::bool, 't'::bool);
SELECT pg_catalog.btboolcmp(NULL::bool, 'f'::bool);
SELECT pg_catalog.btboolcmp('t'::bool, NULL::bool);
SELECT pg_catalog.btboolcmp('t'::bool, 't'::bool);
SELECT pg_catalog.btboolcmp('t'::bool, 'f'::bool);
SELECT pg_catalog.btboolcmp('f'::bool, NULL::bool);
SELECT pg_catalog.btboolcmp('f'::bool, 't'::bool);
SELECT pg_catalog.btboolcmp('f'::bool, 'f'::bool);
-- current_schemas(bool)
SELECT pg_catalog.current_schemas(NULL::bool);
SELECT pg_catalog.current_schemas('t'::bool);
SELECT pg_catalog.current_schemas('f'::bool);
-- database_to_xml(bool, bool, text)
SELECT pg_catalog.database_to_xml(NULL::bool, 't'::bool, 'abc'::text);
SELECT pg_catalog.database_to_xml('t'::bool, 't'::bool, 'abc'::text);
SELECT pg_catalog.database_to_xml('f'::bool, 't'::bool, 'abc'::text);
SELECT pg_catalog.database_to_xml('t'::bool, NULL::bool, 'abc'::text);
SELECT pg_catalog.database_to_xml('t'::bool, 'f'::bool, 'abc'::text);
SELECT pg_catalog.database_to_xml('t'::bool, 't'::bool, NULL::text);
SELECT pg_catalog.database_to_xml('t'::bool, 't'::bool, ''::text);
SELECT pg_catalog.database_to_xml('t'::bool, 't'::bool, 'Hello, World!'::text);
SELECT pg_catalog.database_to_xml('t'::bool, 't'::bool, 'héllo wörld ☃ 日本語 😀'::text);
SELECT pg_catalog.database_to_xml('t'::bool, 't'::bool, ' padded  '::text);
SELECT pg_catalog.database_to_xml('t'::bool, 't'::bool, 'a%b_c\d'::text);
SELECT pg_catalog.database_to_xml('t'::bool, 't'::bool, 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::text);
SELECT pg_catalog.database_to_xml('t'::bool, 't'::bool, '42'::text);
SELECT pg_catalog.database_to_xml('t'::bool, 't'::bool, 'NULL'::text);
SELECT pg_catalog.database_to_xml('t'::bool, 't'::bool, E'tab\tnew\nline'::text);
SELECT pg_catalog.database_to_xml(NULL::bool, NULL::bool, NULL::text);
-- database_to_xml_and_xmlschema(bool, bool, text)
SELECT pg_catalog.database_to_xml_and_xmlschema(NULL::bool, 't'::bool, 'abc'::text);
SELECT pg_catalog.database_to_xml_and_xmlschema('t'::bool, 't'::bool, 'abc'::text);
SELECT pg_catalog.database_to_xml_and_xmlschema('f'::bool, 't'::bool, 'abc'::text);
SELECT pg_catalog.database_to_xml_and_xmlschema('t'::bool, NULL::bool, 'abc'::text);
SELECT pg_catalog.database_to_xml_and_xmlschema('t'::bool, 'f'::bool, 'abc'::text);
SELECT pg_catalog.database_to_xml_and_xmlschema('t'::bool, 't'::bool, NULL::text);
SELECT pg_catalog.database_to_xml_and_xmlschema('t'::bool, 't'::bool, ''::text);
SELECT pg_catalog.database_to_xml_and_xmlschema('t'::bool, 't'::bool, 'Hello, World!'::text);
SELECT pg_catalog.database_to_xml_and_xmlschema('t'::bool, 't'::bool, 'héllo wörld ☃ 日本語 😀'::text);
SELECT pg_catalog.database_to_xml_and_xmlschema('t'::bool, 't'::bool, ' padded  '::text);
SELECT pg_catalog.database_to_xml_and_xmlschema('t'::bool, 't'::bool, 'a%b_c\d'::text);
SELECT pg_catalog.database_to_xml_and_xmlschema('t'::bool, 't'::bool, 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::text);
SELECT pg_catalog.database_to_xml_and_xmlschema('t'::bool, 't'::bool, '42'::text);
SELECT pg_catalog.database_to_xml_and_xmlschema('t'::bool, 't'::bool, 'NULL'::text);
SELECT pg_catalog.database_to_xml_and_xmlschema('t'::bool, 't'::bool, E'tab\tnew\nline'::text);
SELECT pg_catalog.database_to_xml_and_xmlschema(NULL::bool, NULL::bool, NULL::text);
-- database_to_xmlschema(bool, bool, text)
SELECT pg_catalog.database_to_xmlschema(NULL::bool, 't'::bool, 'abc'::text);
SELECT pg_catalog.database_to_xmlschema('t'::bool, 't'::bool, 'abc'::text);
SELECT pg_catalog.database_to_xmlschema('f'::bool, 't'::bool, 'abc'::text);
SELECT pg_catalog.database_to_xmlschema('t'::bool, NULL::bool, 'abc'::text);
SELECT pg_catalog.database_to_xmlschema('t'::bool, 'f'::bool, 'abc'::text);
SELECT pg_catalog.database_to_xmlschema('t'::bool, 't'::bool, NULL::text);
SELECT pg_catalog.database_to_xmlschema('t'::bool, 't'::bool, ''::text);
SELECT pg_catalog.database_to_xmlschema('t'::bool, 't'::bool, 'Hello, World!'::text);
SELECT pg_catalog.database_to_xmlschema('t'::bool, 't'::bool, 'héllo wörld ☃ 日本語 😀'::text);
SELECT pg_catalog.database_to_xmlschema('t'::bool, 't'::bool, ' padded  '::text);
SELECT pg_catalog.database_to_xmlschema('t'::bool, 't'::bool, 'a%b_c\d'::text);
SELECT pg_catalog.database_to_xmlschema('t'::bool, 't'::bool, 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::text);
SELECT pg_catalog.database_to_xmlschema('t'::bool, 't'::bool, '42'::text);
SELECT pg_catalog.database_to_xmlschema('t'::bool, 't'::bool, 'NULL'::text);
SELECT pg_catalog.database_to_xmlschema('t'::bool, 't'::bool, E'tab\tnew\nline'::text);
SELECT pg_catalog.database_to_xmlschema(NULL::bool, NULL::bool, NULL::text);
-- hashbool(bool)
SELECT pg_catalog.hashbool(NULL::bool);
SELECT pg_catalog.hashbool('t'::bool);
SELECT pg_catalog.hashbool('f'::bool);
-- hashboolextended(bool, int8)
SELECT pg_catalog.hashboolextended(NULL::bool, NULL::int8);
SELECT pg_catalog.hashboolextended(NULL::bool, '0'::int8);
SELECT pg_catalog.hashboolextended(NULL::bool, '1'::int8);
SELECT pg_catalog.hashboolextended(NULL::bool, '-1'::int8);
SELECT pg_catalog.hashboolextended(NULL::bool, '9223372036854775807'::int8);
SELECT pg_catalog.hashboolextended(NULL::bool, '-9223372036854775808'::int8);
SELECT pg_catalog.hashboolextended('t'::bool, NULL::int8);
SELECT pg_catalog.hashboolextended('t'::bool, '0'::int8);
SELECT pg_catalog.hashboolextended('t'::bool, '1'::int8);
SELECT pg_catalog.hashboolextended('t'::bool, '-1'::int8);
SELECT pg_catalog.hashboolextended('t'::bool, '9223372036854775807'::int8);
SELECT pg_catalog.hashboolextended('t'::bool, '-9223372036854775808'::int8);
SELECT pg_catalog.hashboolextended('f'::bool, NULL::int8);
SELECT pg_catalog.hashboolextended('f'::bool, '0'::int8);
SELECT pg_catalog.hashboolextended('f'::bool, '1'::int8);
SELECT pg_catalog.hashboolextended('f'::bool, '-1'::int8);
SELECT pg_catalog.hashboolextended('f'::bool, '9223372036854775807'::int8);
SELECT pg_catalog.hashboolextended('f'::bool, '-9223372036854775808'::int8);
-- int4(bool)
SELECT pg_catalog.int4(NULL::bool);
SELECT pg_catalog.int4('t'::bool);
SELECT pg_catalog.int4('f'::bool);
-- text(bool)
SELECT pg_catalog.text(NULL::bool);
SELECT pg_catalog.text('t'::bool);
SELECT pg_catalog.text('f'::bool);
