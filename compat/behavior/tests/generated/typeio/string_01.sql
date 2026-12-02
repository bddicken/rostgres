-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Type input and output by category, string (1 of 1): 270 statements.
-- From bpchar to varchar.
--@ errors unchecked

-- bpchar
SELECT ''::bpchar;
--@ binary
SELECT ''::bpchar;
SELECT ''::bpchar::text::bpchar = ''::bpchar;
SELECT pg_catalog.bpcharsend(''::bpchar);
SELECT ''::bpchar(3);
SELECT 'abc'::bpchar;
--@ binary
SELECT 'abc'::bpchar;
SELECT 'abc'::bpchar::text::bpchar = 'abc'::bpchar;
SELECT pg_catalog.bpcharsend('abc'::bpchar);
SELECT 'abc'::bpchar(3);
SELECT 'abc   '::bpchar;
--@ binary
SELECT 'abc   '::bpchar;
SELECT 'abc   '::bpchar::text::bpchar = 'abc   '::bpchar;
SELECT pg_catalog.bpcharsend('abc   '::bpchar);
SELECT 'abc   '::bpchar(3);
SELECT 'héllo wörld ☃ 日本語 😀'::bpchar;
--@ binary
SELECT 'héllo wörld ☃ 日本語 😀'::bpchar;
SELECT 'héllo wörld ☃ 日本語 😀'::bpchar::text::bpchar = 'héllo wörld ☃ 日本語 😀'::bpchar;
SELECT pg_catalog.bpcharsend('héllo wörld ☃ 日本語 😀'::bpchar);
SELECT 'héllo wörld ☃ 日本語 😀'::bpchar(3);
SELECT 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::bpchar;
--@ binary
SELECT 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::bpchar;
SELECT 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::bpchar::text::bpchar = 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::bpchar;
SELECT pg_catalog.bpcharsend('abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::bpchar);
SELECT 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::bpchar(3);
SELECT '42'::bpchar;
--@ binary
SELECT '42'::bpchar;
SELECT '42'::bpchar::text::bpchar = '42'::bpchar;
SELECT pg_catalog.bpcharsend('42'::bpchar);
SELECT '42'::bpchar(3);
SELECT ' x'::bpchar;
SELECT 'abc x'::bpchar;
SELECT 'abc    x'::bpchar;
SELECT 'héllo wör'::bpchar;
SELECT 'héllo wörld ☃ 日本語 😀 x'::bpchar;
SELECT 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::bpchar;
SELECT 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij x'::bpchar;
SELECT '42 x'::bpchar;
SELECT 'abc                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::bpchar;
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.bpchar');
SELECT * FROM pg_catalog.pg_input_error_info('abc', 'pg_catalog.bpchar');
SELECT * FROM pg_catalog.pg_input_error_info('abc   ', 'pg_catalog.bpchar');
SELECT * FROM pg_catalog.pg_input_error_info('héllo wörld ☃ 日本語 😀', 'pg_catalog.bpchar');
SELECT * FROM pg_catalog.pg_input_error_info('abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij', 'pg_catalog.bpchar');
SELECT * FROM pg_catalog.pg_input_error_info('42', 'pg_catalog.bpchar');
SELECT * FROM pg_catalog.pg_input_error_info(' x', 'pg_catalog.bpchar');
SELECT * FROM pg_catalog.pg_input_error_info('abc x', 'pg_catalog.bpchar');
SELECT * FROM pg_catalog.pg_input_error_info('abc    x', 'pg_catalog.bpchar');
SELECT * FROM pg_catalog.pg_input_error_info('héllo wör', 'pg_catalog.bpchar');
SELECT * FROM pg_catalog.pg_input_error_info('héllo wörld ☃ 日本語 😀 x', 'pg_catalog.bpchar');
SELECT * FROM pg_catalog.pg_input_error_info('abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij', 'pg_catalog.bpchar');
SELECT * FROM pg_catalog.pg_input_error_info('abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij x', 'pg_catalog.bpchar');
SELECT * FROM pg_catalog.pg_input_error_info('42 x', 'pg_catalog.bpchar');
SELECT * FROM pg_catalog.pg_input_error_info('abc                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.bpchar');
--@ binary
SELECT NULL::bpchar;
-- name
SELECT ''::name;
--@ binary
SELECT ''::name;
SELECT ''::name::text::name = ''::name;
SELECT pg_catalog.namesend(''::name);
SELECT 'abc'::name;
--@ binary
SELECT 'abc'::name;
SELECT 'abc'::name::text::name = 'abc'::name;
SELECT pg_catalog.namesend('abc'::name);
SELECT 'pg_class'::name;
--@ binary
SELECT 'pg_class'::name;
SELECT 'pg_class'::name::text::name = 'pg_class'::name;
SELECT pg_catalog.namesend('pg_class'::name);
SELECT 'postgres'::name;
--@ binary
SELECT 'postgres'::name;
SELECT 'postgres'::name::text::name = 'postgres'::name;
SELECT pg_catalog.namesend('postgres'::name);
SELECT 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx'::name;
--@ binary
SELECT 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx'::name;
SELECT 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx'::name::text::name = 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx'::name;
SELECT pg_catalog.namesend('xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx'::name);
SELECT 'yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy'::name;
--@ binary
SELECT 'yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy'::name;
SELECT 'yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy'::name::text::name = 'yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy'::name;
SELECT pg_catalog.namesend('yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy'::name);
SELECT 'héllo wörld ☃ 日本語 😀'::name;
--@ binary
SELECT 'héllo wörld ☃ 日本語 😀'::name;
SELECT 'héllo wörld ☃ 日本語 😀'::name::text::name = 'héllo wörld ☃ 日本語 😀'::name;
SELECT pg_catalog.namesend('héllo wörld ☃ 日本語 😀'::name);
SELECT 'éééééééééééééééééééééééééééééééééééééééé'::name;
--@ binary
SELECT 'éééééééééééééééééééééééééééééééééééééééé'::name;
SELECT 'éééééééééééééééééééééééééééééééééééééééé'::name::text::name = 'éééééééééééééééééééééééééééééééééééééééé'::name;
SELECT pg_catalog.namesend('éééééééééééééééééééééééééééééééééééééééé'::name);
SELECT ' x'::name;
SELECT 'abc x'::name;
SELECT 'pg_c'::name;
SELECT 'pg_class x'::name;
SELECT 'post'::name;
SELECT 'postgres x'::name;
SELECT 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx'::name;
SELECT 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx x'::name;
SELECT 'yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy'::name;
SELECT 'yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy x'::name;
SELECT 'héllo wör'::name;
SELECT 'héllo wörld ☃ 日本語 😀 x'::name;
SELECT 'éééééééééééééééééééé'::name;
SELECT 'éééééééééééééééééééééééééééééééééééééééé x'::name;
SELECT 'abc                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::name;
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('abc', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('pg_class', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('postgres', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('héllo wörld ☃ 日本語 😀', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('éééééééééééééééééééééééééééééééééééééééé', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info(' x', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('abc x', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('pg_c', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('pg_class x', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('post', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('postgres x', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx x', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy x', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('héllo wör', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('héllo wörld ☃ 日本語 😀 x', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('éééééééééééééééééééé', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('éééééééééééééééééééééééééééééééééééééééé x', 'pg_catalog.name');
SELECT * FROM pg_catalog.pg_input_error_info('abc                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.name');
--@ binary
SELECT NULL::name;
-- text
SELECT ''::text;
--@ binary
SELECT ''::text;
SELECT ''::text::text::text = ''::text;
SELECT pg_catalog.textsend(''::text);
SELECT 'abc'::text;
--@ binary
SELECT 'abc'::text;
SELECT 'abc'::text::text::text = 'abc'::text;
SELECT pg_catalog.textsend('abc'::text);
SELECT 'Hello, World!'::text;
--@ binary
SELECT 'Hello, World!'::text;
SELECT 'Hello, World!'::text::text::text = 'Hello, World!'::text;
SELECT pg_catalog.textsend('Hello, World!'::text);
SELECT 'héllo wörld ☃ 日本語 😀'::text;
--@ binary
SELECT 'héllo wörld ☃ 日本語 😀'::text;
SELECT 'héllo wörld ☃ 日本語 😀'::text::text::text = 'héllo wörld ☃ 日本語 😀'::text;
SELECT pg_catalog.textsend('héllo wörld ☃ 日本語 😀'::text);
SELECT ' padded  '::text;
--@ binary
SELECT ' padded  '::text;
SELECT ' padded  '::text::text::text = ' padded  '::text;
SELECT pg_catalog.textsend(' padded  '::text);
SELECT 'a%b_c\d'::text;
--@ binary
SELECT 'a%b_c\d'::text;
SELECT 'a%b_c\d'::text::text::text = 'a%b_c\d'::text;
SELECT pg_catalog.textsend('a%b_c\d'::text);
SELECT 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::text;
--@ binary
SELECT 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::text;
SELECT 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::text::text::text = 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::text;
SELECT pg_catalog.textsend('abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::text);
SELECT '42'::text;
--@ binary
SELECT '42'::text;
SELECT '42'::text::text::text = '42'::text;
SELECT pg_catalog.textsend('42'::text);
SELECT 'NULL'::text;
--@ binary
SELECT 'NULL'::text;
SELECT 'NULL'::text::text::text = 'NULL'::text;
SELECT pg_catalog.textsend('NULL'::text);
SELECT E'tab\tnew\nline'::text;
--@ binary
SELECT E'tab\tnew\nline'::text;
SELECT E'tab\tnew\nline'::text::text::text = E'tab\tnew\nline'::text;
SELECT pg_catalog.textsend(E'tab\tnew\nline'::text);
SELECT ' x'::text;
SELECT 'abc x'::text;
SELECT 'Hello,'::text;
SELECT 'Hello, World! x'::text;
SELECT 'héllo wör'::text;
SELECT 'héllo wörld ☃ 日本語 😀 x'::text;
SELECT ' pad'::text;
SELECT ' padded   x'::text;
SELECT 'a%b'::text;
SELECT 'a%b_c\d x'::text;
SELECT 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::text;
SELECT 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij x'::text;
SELECT '42 x'::text;
SELECT 'NU'::text;
SELECT 'NULL x'::text;
SELECT E'tab\tne'::text;
SELECT E'tab\tnew\nline x'::text;
SELECT 'abc                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::text;
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('abc', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('Hello, World!', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('héllo wörld ☃ 日本語 😀', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info(' padded  ', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('a%b_c\d', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('42', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('NULL', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info(E'tab\tnew\nline', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info(' x', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('abc x', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('Hello,', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('Hello, World! x', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('héllo wör', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('héllo wörld ☃ 日本語 😀 x', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info(' pad', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info(' padded   x', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('a%b', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('a%b_c\d x', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij x', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('42 x', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('NU', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('NULL x', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info(E'tab\tne', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info(E'tab\tnew\nline x', 'pg_catalog.text');
SELECT * FROM pg_catalog.pg_input_error_info('abc                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.text');
--@ binary
SELECT NULL::text;
-- varchar
SELECT ''::"varchar";
--@ binary
SELECT ''::"varchar";
SELECT ''::"varchar"::text::"varchar"::text = ''::"varchar"::text;
SELECT pg_catalog.varcharsend(''::"varchar");
SELECT ''::"varchar"(3);
SELECT 'abc'::"varchar";
--@ binary
SELECT 'abc'::"varchar";
SELECT 'abc'::"varchar"::text::"varchar"::text = 'abc'::"varchar"::text;
SELECT pg_catalog.varcharsend('abc'::"varchar");
SELECT 'abc'::"varchar"(3);
SELECT 'héllo wörld ☃ 日本語 😀'::"varchar";
--@ binary
SELECT 'héllo wörld ☃ 日本語 😀'::"varchar";
SELECT 'héllo wörld ☃ 日本語 😀'::"varchar"::text::"varchar"::text = 'héllo wörld ☃ 日本語 😀'::"varchar"::text;
SELECT pg_catalog.varcharsend('héllo wörld ☃ 日本語 😀'::"varchar");
SELECT 'héllo wörld ☃ 日本語 😀'::"varchar"(3);
SELECT ' padded  '::"varchar";
--@ binary
SELECT ' padded  '::"varchar";
SELECT ' padded  '::"varchar"::text::"varchar"::text = ' padded  '::"varchar"::text;
SELECT pg_catalog.varcharsend(' padded  '::"varchar");
SELECT ' padded  '::"varchar"(3);
SELECT 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::"varchar";
--@ binary
SELECT 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::"varchar";
SELECT 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::"varchar"::text::"varchar"::text = 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::"varchar"::text;
SELECT pg_catalog.varcharsend('abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::"varchar");
SELECT 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::"varchar"(3);
SELECT '42'::"varchar";
--@ binary
SELECT '42'::"varchar";
SELECT '42'::"varchar"::text::"varchar"::text = '42'::"varchar"::text;
SELECT pg_catalog.varcharsend('42'::"varchar");
SELECT '42'::"varchar"(3);
SELECT ' x'::"varchar";
SELECT 'abc x'::"varchar";
SELECT 'héllo wör'::"varchar";
SELECT 'héllo wörld ☃ 日本語 😀 x'::"varchar";
SELECT ' pad'::"varchar";
SELECT ' padded   x'::"varchar";
SELECT 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij'::"varchar";
SELECT 'abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij x'::"varchar";
SELECT '42 x'::"varchar";
SELECT 'abc                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::"varchar";
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog."varchar"');
SELECT * FROM pg_catalog.pg_input_error_info('abc', 'pg_catalog."varchar"');
SELECT * FROM pg_catalog.pg_input_error_info('héllo wörld ☃ 日本語 😀', 'pg_catalog."varchar"');
SELECT * FROM pg_catalog.pg_input_error_info(' padded  ', 'pg_catalog."varchar"');
SELECT * FROM pg_catalog.pg_input_error_info('abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij', 'pg_catalog."varchar"');
SELECT * FROM pg_catalog.pg_input_error_info('42', 'pg_catalog."varchar"');
SELECT * FROM pg_catalog.pg_input_error_info(' x', 'pg_catalog."varchar"');
SELECT * FROM pg_catalog.pg_input_error_info('abc x', 'pg_catalog."varchar"');
SELECT * FROM pg_catalog.pg_input_error_info('héllo wör', 'pg_catalog."varchar"');
SELECT * FROM pg_catalog.pg_input_error_info('héllo wörld ☃ 日本語 😀 x', 'pg_catalog."varchar"');
SELECT * FROM pg_catalog.pg_input_error_info(' pad', 'pg_catalog."varchar"');
SELECT * FROM pg_catalog.pg_input_error_info(' padded   x', 'pg_catalog."varchar"');
SELECT * FROM pg_catalog.pg_input_error_info('abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij', 'pg_catalog."varchar"');
SELECT * FROM pg_catalog.pg_input_error_info('abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij x', 'pg_catalog."varchar"');
SELECT * FROM pg_catalog.pg_input_error_info('42 x', 'pg_catalog."varchar"');
SELECT * FROM pg_catalog.pg_input_error_info('abc                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog."varchar"');
--@ binary
SELECT NULL::"varchar";
