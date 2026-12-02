-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Type input and output by category, misc (1 of 1): 1450 statements.
-- From aclitem to xml.
--@ errors unchecked

-- aclitem
SELECT 'postgres=arwdDxtm/postgres'::aclitem;
--@ binary
SELECT 'postgres=arwdDxtm/postgres'::aclitem;
SELECT 'postgres=arwdDxtm/postgres'::aclitem::text::aclitem = 'postgres=arwdDxtm/postgres'::aclitem;
SELECT '=r/postgres'::aclitem;
--@ binary
SELECT '=r/postgres'::aclitem;
SELECT '=r/postgres'::aclitem::text::aclitem = '=r/postgres'::aclitem;
SELECT 'postgres=r*w/postgres'::aclitem;
--@ binary
SELECT 'postgres=r*w/postgres'::aclitem;
SELECT 'postgres=r*w/postgres'::aclitem::text::aclitem = 'postgres=r*w/postgres'::aclitem;
SELECT '=/postgres'::aclitem;
--@ binary
SELECT '=/postgres'::aclitem;
SELECT '=/postgres'::aclitem::text::aclitem = '=/postgres'::aclitem;
SELECT ''::aclitem;
SELECT ' '::aclitem;
SELECT 'garbage'::aclitem;
SELECT E'\x01'::aclitem;
SELECT 'nosuchuser=r/postgres'::aclitem;
SELECT 'postgres=q/postgres'::aclitem;
SELECT 'postgres'::aclitem;
SELECT '=r/nosuchuser'::aclitem;
SELECT '=r'::aclitem;
SELECT 'postgres=arwd'::aclitem;
SELECT 'postgres=arwdDxtm/postgres x'::aclitem;
SELECT '=r/po'::aclitem;
SELECT '=r/postgres x'::aclitem;
SELECT 'postgres=r'::aclitem;
SELECT 'postgres=r*w/postgres x'::aclitem;
SELECT '=/pos'::aclitem;
SELECT '=/postgres x'::aclitem;
SELECT '=r/postgres                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::aclitem;
SELECT * FROM pg_catalog.pg_input_error_info('postgres=arwdDxtm/postgres', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('=r/postgres', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('postgres=r*w/postgres', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('=/postgres', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('nosuchuser=r/postgres', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('postgres=q/postgres', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('postgres', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('=r/nosuchuser', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('=r', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('postgres=arwd', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('postgres=arwdDxtm/postgres x', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('=r/po', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('=r/postgres x', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('postgres=r', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('postgres=r*w/postgres x', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('=/pos', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('=/postgres x', 'pg_catalog.aclitem');
SELECT * FROM pg_catalog.pg_input_error_info('=r/postgres                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.aclitem');
--@ binary
SELECT NULL::aclitem;
-- bytea
SELECT ''::bytea;
--@ binary
SELECT ''::bytea;
SELECT ''::bytea::text::bytea = ''::bytea;
SELECT pg_catalog.byteasend(''::bytea);
SELECT '\x'::bytea;
--@ binary
SELECT '\x'::bytea;
SELECT '\x'::bytea::text::bytea = '\x'::bytea;
SELECT pg_catalog.byteasend('\x'::bytea);
SELECT '\xdeadbeef'::bytea;
--@ binary
SELECT '\xdeadbeef'::bytea;
SELECT '\xdeadbeef'::bytea::text::bytea = '\xdeadbeef'::bytea;
SELECT pg_catalog.byteasend('\xdeadbeef'::bytea);
SELECT '\x00'::bytea;
--@ binary
SELECT '\x00'::bytea;
SELECT '\x00'::bytea::text::bytea = '\x00'::bytea;
SELECT pg_catalog.byteasend('\x00'::bytea);
SELECT 'abc'::bytea;
--@ binary
SELECT 'abc'::bytea;
SELECT 'abc'::bytea::text::bytea = 'abc'::bytea;
SELECT pg_catalog.byteasend('abc'::bytea);
SELECT '\000\001\377'::bytea;
--@ binary
SELECT '\000\001\377'::bytea;
SELECT '\000\001\377'::bytea::text::bytea = '\000\001\377'::bytea;
SELECT pg_catalog.byteasend('\000\001\377'::bytea);
SELECT '\x0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'::bytea;
--@ binary
SELECT '\x0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'::bytea;
SELECT '\x0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'::bytea::text::bytea = '\x0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'::bytea;
SELECT pg_catalog.byteasend('\x0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'::bytea);
SELECT 'a\\b'::bytea;
--@ binary
SELECT 'a\\b'::bytea;
SELECT 'a\\b'::bytea::text::bytea = 'a\\b'::bytea;
SELECT pg_catalog.byteasend('a\\b'::bytea);
SELECT '\x1'::bytea;
SELECT '\xzz'::bytea;
SELECT '\'::bytea;
SELECT '\400'::bytea;
SELECT '\x 12'::bytea;
SELECT '\x12 34'::bytea;
SELECT E'\\x12\t34'::bytea;
SELECT '\08'::bytea;
SELECT '\x0g'::bytea;
SELECT '\\'::bytea;
SELECT ' x'::bytea;
SELECT '\x x'::bytea;
SELECT '\xdea'::bytea;
SELECT '\xdeadbeef x'::bytea;
SELECT '\x00 x'::bytea;
SELECT 'abc x'::bytea;
SELECT '\000\0'::bytea;
SELECT '\000\001\377 x'::bytea;
SELECT '\x0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde'::bytea;
SELECT '\x0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef x'::bytea;
SELECT 'a\'::bytea;
SELECT 'a\\b x'::bytea;
SELECT '\x                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::bytea;
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\x', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\xdeadbeef', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\x00', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('abc', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\000\001\377', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\x0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('a\\b', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\x1', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\xzz', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\400', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\x 12', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\x12 34', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info(E'\\x12\t34', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\08', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\x0g', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\\', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info(' x', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\x x', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\xdea', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\xdeadbeef x', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\x00 x', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('abc x', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\000\0', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\000\001\377 x', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\x0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\x0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef x', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('a\', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('a\\b x', 'pg_catalog.bytea');
SELECT * FROM pg_catalog.pg_input_error_info('\x                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.bytea');
--@ binary
SELECT NULL::bytea;
-- cid
SELECT '0'::cid;
--@ binary
SELECT '0'::cid;
SELECT '0'::cid::text::cid = '0'::cid;
SELECT pg_catalog.cidsend('0'::cid);
SELECT '1'::cid;
--@ binary
SELECT '1'::cid;
SELECT '1'::cid::text::cid = '1'::cid;
SELECT pg_catalog.cidsend('1'::cid);
SELECT '3'::cid;
--@ binary
SELECT '3'::cid;
SELECT '3'::cid::text::cid = '3'::cid;
SELECT pg_catalog.cidsend('3'::cid);
SELECT '4294967295'::cid;
--@ binary
SELECT '4294967295'::cid;
SELECT '4294967295'::cid::text::cid = '4294967295'::cid;
SELECT pg_catalog.cidsend('4294967295'::cid);
SELECT ''::cid;
SELECT ' '::cid;
SELECT 'garbage'::cid;
SELECT E'\x01'::cid;
SELECT '4294967296'::cid;
SELECT '-1'::cid;
SELECT '0 x'::cid;
SELECT '1 x'::cid;
SELECT '3 x'::cid;
SELECT '42949'::cid;
SELECT '4294967295 x'::cid;
SELECT '1                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::cid;
SELECT * FROM pg_catalog.pg_input_error_info('0', 'pg_catalog.cid');
SELECT * FROM pg_catalog.pg_input_error_info('1', 'pg_catalog.cid');
SELECT * FROM pg_catalog.pg_input_error_info('3', 'pg_catalog.cid');
SELECT * FROM pg_catalog.pg_input_error_info('4294967295', 'pg_catalog.cid');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.cid');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.cid');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.cid');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.cid');
SELECT * FROM pg_catalog.pg_input_error_info('4294967296', 'pg_catalog.cid');
SELECT * FROM pg_catalog.pg_input_error_info('-1', 'pg_catalog.cid');
SELECT * FROM pg_catalog.pg_input_error_info('0 x', 'pg_catalog.cid');
SELECT * FROM pg_catalog.pg_input_error_info('1 x', 'pg_catalog.cid');
SELECT * FROM pg_catalog.pg_input_error_info('3 x', 'pg_catalog.cid');
SELECT * FROM pg_catalog.pg_input_error_info('42949', 'pg_catalog.cid');
SELECT * FROM pg_catalog.pg_input_error_info('4294967295 x', 'pg_catalog.cid');
SELECT * FROM pg_catalog.pg_input_error_info('1                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.cid');
--@ binary
SELECT NULL::cid;
-- gtsvector
SELECT ''::gtsvector;
SELECT 'x'::gtsvector;
SELECT '{}'::gtsvector;
SELECT 'x                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::gtsvector;
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.gtsvector');
SELECT * FROM pg_catalog.pg_input_error_info('x', 'pg_catalog.gtsvector');
SELECT * FROM pg_catalog.pg_input_error_info('{}', 'pg_catalog.gtsvector');
SELECT * FROM pg_catalog.pg_input_error_info('x                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.gtsvector');
--@ binary
SELECT NULL::gtsvector;
-- json
SELECT 'null'::"json";
--@ binary
SELECT 'null'::"json";
SELECT 'null'::"json"::text::"json"::text = 'null'::"json"::text;
SELECT pg_catalog.json_send('null'::"json");
SELECT '{}'::"json";
--@ binary
SELECT '{}'::"json";
SELECT '{}'::"json"::text::"json"::text = '{}'::"json"::text;
SELECT pg_catalog.json_send('{}'::"json");
SELECT '[]'::"json";
--@ binary
SELECT '[]'::"json";
SELECT '[]'::"json"::text::"json"::text = '[]'::"json"::text;
SELECT pg_catalog.json_send('[]'::"json");
SELECT '{"a":1,"abc":[1,2,{"c":null}],"42":"x"}'::"json";
--@ binary
SELECT '{"a":1,"abc":[1,2,{"c":null}],"42":"x"}'::"json";
SELECT '{"a":1,"abc":[1,2,{"c":null}],"42":"x"}'::"json"::text::"json"::text = '{"a":1,"abc":[1,2,{"c":null}],"42":"x"}'::"json"::text;
SELECT pg_catalog.json_send('{"a":1,"abc":[1,2,{"c":null}],"42":"x"}'::"json");
SELECT '"str"'::"json";
--@ binary
SELECT '"str"'::"json";
SELECT '"str"'::"json"::text::"json"::text = '"str"'::"json"::text;
SELECT pg_catalog.json_send('"str"'::"json");
SELECT '1e400'::"json";
--@ binary
SELECT '1e400'::"json";
SELECT '1e400'::"json"::text::"json"::text = '1e400'::"json"::text;
SELECT pg_catalog.json_send('1e400'::"json");
SELECT '[1,"two",3.0,true,false,null]'::"json";
--@ binary
SELECT '[1,"two",3.0,true,false,null]'::"json";
SELECT '[1,"two",3.0,true,false,null]'::"json"::text::"json"::text = '[1,"two",3.0,true,false,null]'::"json"::text;
SELECT pg_catalog.json_send('[1,"two",3.0,true,false,null]'::"json");
SELECT '{"a":{"b":{"c":{"d":[1,2,3]}}}}'::"json";
--@ binary
SELECT '{"a":{"b":{"c":{"d":[1,2,3]}}}}'::"json";
SELECT '{"a":{"b":{"c":{"d":[1,2,3]}}}}'::"json"::text::"json"::text = '{"a":{"b":{"c":{"d":[1,2,3]}}}}'::"json"::text;
SELECT pg_catalog.json_send('{"a":{"b":{"c":{"d":[1,2,3]}}}}'::"json");
SELECT '"é☃😀"'::"json";
--@ binary
SELECT '"é☃😀"'::"json";
SELECT '"é☃😀"'::"json"::text::"json"::text = '"é☃😀"'::"json"::text;
SELECT pg_catalog.json_send('"é☃😀"'::"json");
SELECT '{"a":1,"a":2}'::"json";
--@ binary
SELECT '{"a":1,"a":2}'::"json";
SELECT '{"a":1,"a":2}'::"json"::text::"json"::text = '{"a":1,"a":2}'::"json"::text;
SELECT pg_catalog.json_send('{"a":1,"a":2}'::"json");
SELECT '-0'::"json";
--@ binary
SELECT '-0'::"json";
SELECT '-0'::"json"::text::"json"::text = '-0'::"json"::text;
SELECT pg_catalog.json_send('-0'::"json");
SELECT '{"2000-01-01":"12:34:56"}'::"json";
--@ binary
SELECT '{"2000-01-01":"12:34:56"}'::"json";
SELECT '{"2000-01-01":"12:34:56"}'::"json"::text::"json"::text = '{"2000-01-01":"12:34:56"}'::"json"::text;
SELECT pg_catalog.json_send('{"2000-01-01":"12:34:56"}'::"json");
SELECT ''::"json";
SELECT ' '::"json";
SELECT 'garbage'::"json";
SELECT E'\x01'::"json";
SELECT '{'::"json";
SELECT '{"a":}'::"json";
SELECT '{''a'':1}'::"json";
SELECT '[1,]'::"json";
SELECT '"\ud83d"'::"json";
SELECT '{"a":1}x'::"json";
SELECT 'tru'::"json";
SELECT '[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]'::"json";
SELECT '"\u00e9"'::"json";
SELECT 'NaN'::"json";
SELECT '01'::"json";
SELECT '"\u0000"'::"json";
SELECT '{"a" 1}'::"json";
SELECT '"\x"'::"json";
SELECT '1.'::"json";
SELECT '.1'::"json";
SELECT '-'::"json";
SELECT '[1 2]'::"json";
SELECT 'nu'::"json";
SELECT 'null x'::"json";
SELECT '{} x'::"json";
SELECT '[] x'::"json";
SELECT '{"a":1,"abc":[1,2,{'::"json";
SELECT '{"a":1,"abc":[1,2,{"c":null}],"42":"x"} x'::"json";
SELECT '"s'::"json";
SELECT '"str" x'::"json";
SELECT '1e'::"json";
SELECT '1e400 x'::"json";
SELECT '[1,"two",3.0,t'::"json";
SELECT '[1,"two",3.0,true,false,null] x'::"json";
SELECT '{"a":{"b":{"c":'::"json";
SELECT '{"a":{"b":{"c":{"d":[1,2,3]}}}} x'::"json";
SELECT '"é'::"json";
SELECT '"é☃😀" x'::"json";
SELECT '{"a":1'::"json";
SELECT '{"a":1,"a":2} x'::"json";
SELECT '-0 x'::"json";
SELECT '{"2000-01-01'::"json";
SELECT '{"2000-01-01":"12:34:56"} x'::"json";
SELECT '{}                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::"json";
SELECT * FROM pg_catalog.pg_input_error_info('null', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{}', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('[]', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":1,"abc":[1,2,{"c":null}],"42":"x"}', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('"str"', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('1e400', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('[1,"two",3.0,true,false,null]', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":{"b":{"c":{"d":[1,2,3]}}}}', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('"é☃😀"', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":1,"a":2}', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('-0', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{"2000-01-01":"12:34:56"}', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":}', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{''a'':1}', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('[1,]', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('"\ud83d"', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":1}x', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('tru', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('"\u00e9"', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('NaN', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('01', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('"\u0000"', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{"a" 1}', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('"\x"', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('1.', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('.1', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('-', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('[1 2]', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('nu', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('null x', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{} x', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('[] x', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":1,"abc":[1,2,{', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":1,"abc":[1,2,{"c":null}],"42":"x"} x', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('"s', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('"str" x', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('1e', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('1e400 x', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('[1,"two",3.0,t', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('[1,"two",3.0,true,false,null] x', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":{"b":{"c":', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":{"b":{"c":{"d":[1,2,3]}}}} x', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('"é', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('"é☃😀" x', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":1', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":1,"a":2} x', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('-0 x', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{"2000-01-01', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{"2000-01-01":"12:34:56"} x', 'pg_catalog."json"');
SELECT * FROM pg_catalog.pg_input_error_info('{}                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog."json"');
--@ binary
SELECT NULL::"json";
-- jsonb
SELECT 'null'::jsonb;
--@ binary
SELECT 'null'::jsonb;
SELECT 'null'::jsonb::text::jsonb = 'null'::jsonb;
SELECT pg_catalog.jsonb_send('null'::jsonb);
SELECT '{}'::jsonb;
--@ binary
SELECT '{}'::jsonb;
SELECT '{}'::jsonb::text::jsonb = '{}'::jsonb;
SELECT pg_catalog.jsonb_send('{}'::jsonb);
SELECT '[]'::jsonb;
--@ binary
SELECT '[]'::jsonb;
SELECT '[]'::jsonb::text::jsonb = '[]'::jsonb;
SELECT pg_catalog.jsonb_send('[]'::jsonb);
SELECT '{"a":1,"abc":[1,2,{"c":null}],"42":"x"}'::jsonb;
--@ binary
SELECT '{"a":1,"abc":[1,2,{"c":null}],"42":"x"}'::jsonb;
SELECT '{"a":1,"abc":[1,2,{"c":null}],"42":"x"}'::jsonb::text::jsonb = '{"a":1,"abc":[1,2,{"c":null}],"42":"x"}'::jsonb;
SELECT pg_catalog.jsonb_send('{"a":1,"abc":[1,2,{"c":null}],"42":"x"}'::jsonb);
SELECT '"str"'::jsonb;
--@ binary
SELECT '"str"'::jsonb;
SELECT '"str"'::jsonb::text::jsonb = '"str"'::jsonb;
SELECT pg_catalog.jsonb_send('"str"'::jsonb);
SELECT '1e400'::jsonb;
--@ binary
SELECT '1e400'::jsonb;
SELECT '1e400'::jsonb::text::jsonb = '1e400'::jsonb;
SELECT pg_catalog.jsonb_send('1e400'::jsonb);
SELECT '[1,"two",3.0,true,false,null]'::jsonb;
--@ binary
SELECT '[1,"two",3.0,true,false,null]'::jsonb;
SELECT '[1,"two",3.0,true,false,null]'::jsonb::text::jsonb = '[1,"two",3.0,true,false,null]'::jsonb;
SELECT pg_catalog.jsonb_send('[1,"two",3.0,true,false,null]'::jsonb);
SELECT '{"a":{"b":{"c":{"d":[1,2,3]}}}}'::jsonb;
--@ binary
SELECT '{"a":{"b":{"c":{"d":[1,2,3]}}}}'::jsonb;
SELECT '{"a":{"b":{"c":{"d":[1,2,3]}}}}'::jsonb::text::jsonb = '{"a":{"b":{"c":{"d":[1,2,3]}}}}'::jsonb;
SELECT pg_catalog.jsonb_send('{"a":{"b":{"c":{"d":[1,2,3]}}}}'::jsonb);
SELECT '"é☃😀"'::jsonb;
--@ binary
SELECT '"é☃😀"'::jsonb;
SELECT '"é☃😀"'::jsonb::text::jsonb = '"é☃😀"'::jsonb;
SELECT pg_catalog.jsonb_send('"é☃😀"'::jsonb);
SELECT '{"a":1,"a":2}'::jsonb;
--@ binary
SELECT '{"a":1,"a":2}'::jsonb;
SELECT '{"a":1,"a":2}'::jsonb::text::jsonb = '{"a":1,"a":2}'::jsonb;
SELECT pg_catalog.jsonb_send('{"a":1,"a":2}'::jsonb);
SELECT '-0'::jsonb;
--@ binary
SELECT '-0'::jsonb;
SELECT '-0'::jsonb::text::jsonb = '-0'::jsonb;
SELECT pg_catalog.jsonb_send('-0'::jsonb);
SELECT '{"2000-01-01":"12:34:56"}'::jsonb;
--@ binary
SELECT '{"2000-01-01":"12:34:56"}'::jsonb;
SELECT '{"2000-01-01":"12:34:56"}'::jsonb::text::jsonb = '{"2000-01-01":"12:34:56"}'::jsonb;
SELECT pg_catalog.jsonb_send('{"2000-01-01":"12:34:56"}'::jsonb);
SELECT ''::jsonb;
SELECT ' '::jsonb;
SELECT 'garbage'::jsonb;
SELECT E'\x01'::jsonb;
SELECT '{'::jsonb;
SELECT '{"a":}'::jsonb;
SELECT '{''a'':1}'::jsonb;
SELECT '[1,]'::jsonb;
SELECT '"\ud83d"'::jsonb;
SELECT '{"a":1}x'::jsonb;
SELECT 'tru'::jsonb;
SELECT '[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]'::jsonb;
SELECT '"\u00e9"'::jsonb;
SELECT 'NaN'::jsonb;
SELECT '01'::jsonb;
SELECT '"\u0000"'::jsonb;
SELECT '{"a" 1}'::jsonb;
SELECT '"\x"'::jsonb;
SELECT '1.'::jsonb;
SELECT '.1'::jsonb;
SELECT '-'::jsonb;
SELECT '[1 2]'::jsonb;
SELECT 'nu'::jsonb;
SELECT 'null x'::jsonb;
SELECT '{} x'::jsonb;
SELECT '[] x'::jsonb;
SELECT '{"a":1,"abc":[1,2,{'::jsonb;
SELECT '{"a":1,"abc":[1,2,{"c":null}],"42":"x"} x'::jsonb;
SELECT '"s'::jsonb;
SELECT '"str" x'::jsonb;
SELECT '1e'::jsonb;
SELECT '1e400 x'::jsonb;
SELECT '[1,"two",3.0,t'::jsonb;
SELECT '[1,"two",3.0,true,false,null] x'::jsonb;
SELECT '{"a":{"b":{"c":'::jsonb;
SELECT '{"a":{"b":{"c":{"d":[1,2,3]}}}} x'::jsonb;
SELECT '"é'::jsonb;
SELECT '"é☃😀" x'::jsonb;
SELECT '{"a":1'::jsonb;
SELECT '{"a":1,"a":2} x'::jsonb;
SELECT '-0 x'::jsonb;
SELECT '{"2000-01-01'::jsonb;
SELECT '{"2000-01-01":"12:34:56"} x'::jsonb;
SELECT '{}                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::jsonb;
SELECT * FROM pg_catalog.pg_input_error_info('null', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{}', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('[]', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":1,"abc":[1,2,{"c":null}],"42":"x"}', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('"str"', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('1e400', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('[1,"two",3.0,true,false,null]', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":{"b":{"c":{"d":[1,2,3]}}}}', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('"é☃😀"', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":1,"a":2}', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('-0', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{"2000-01-01":"12:34:56"}', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":}', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{''a'':1}', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('[1,]', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('"\ud83d"', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":1}x', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('tru', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('"\u00e9"', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('NaN', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('01', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('"\u0000"', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{"a" 1}', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('"\x"', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('1.', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('.1', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('-', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('[1 2]', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('nu', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('null x', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{} x', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('[] x', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":1,"abc":[1,2,{', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":1,"abc":[1,2,{"c":null}],"42":"x"} x', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('"s', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('"str" x', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('1e', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('1e400 x', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('[1,"two",3.0,t', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('[1,"two",3.0,true,false,null] x', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":{"b":{"c":', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":{"b":{"c":{"d":[1,2,3]}}}} x', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('"é', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('"é☃😀" x', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":1', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{"a":1,"a":2} x', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('-0 x', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{"2000-01-01', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{"2000-01-01":"12:34:56"} x', 'pg_catalog.jsonb');
SELECT * FROM pg_catalog.pg_input_error_info('{}                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.jsonb');
--@ binary
SELECT NULL::jsonb;
-- jsonpath
SELECT '$'::jsonpath;
--@ binary
SELECT '$'::jsonpath;
SELECT '$'::jsonpath::text::jsonpath::text = '$'::jsonpath::text;
SELECT pg_catalog.jsonpath_send('$'::jsonpath);
SELECT '$.a'::jsonpath;
--@ binary
SELECT '$.a'::jsonpath;
SELECT '$.a'::jsonpath::text::jsonpath::text = '$.a'::jsonpath::text;
SELECT pg_catalog.jsonpath_send('$.a'::jsonpath);
SELECT '$.a[*] ? (@ > 1)'::jsonpath;
--@ binary
SELECT '$.a[*] ? (@ > 1)'::jsonpath;
SELECT '$.a[*] ? (@ > 1)'::jsonpath::text::jsonpath::text = '$.a[*] ? (@ > 1)'::jsonpath::text;
SELECT pg_catalog.jsonpath_send('$.a[*] ? (@ > 1)'::jsonpath);
SELECT 'strict $.**'::jsonpath;
--@ binary
SELECT 'strict $.**'::jsonpath;
SELECT 'strict $.**'::jsonpath::text::jsonpath::text = 'strict $.**'::jsonpath::text;
SELECT pg_catalog.jsonpath_send('strict $.**'::jsonpath);
SELECT 'lax $[0 to last]'::jsonpath;
--@ binary
SELECT 'lax $[0 to last]'::jsonpath;
SELECT 'lax $[0 to last]'::jsonpath::text::jsonpath::text = 'lax $[0 to last]'::jsonpath::text;
SELECT pg_catalog.jsonpath_send('lax $[0 to last]'::jsonpath);
SELECT '$ like_regex "^a" flag "i"'::jsonpath;
--@ binary
SELECT '$ like_regex "^a" flag "i"'::jsonpath;
SELECT '$ like_regex "^a" flag "i"'::jsonpath::text::jsonpath::text = '$ like_regex "^a" flag "i"'::jsonpath::text;
SELECT pg_catalog.jsonpath_send('$ like_regex "^a" flag "i"'::jsonpath);
SELECT '$.datetime()'::jsonpath;
--@ binary
SELECT '$.datetime()'::jsonpath;
SELECT '$.datetime()'::jsonpath::text::jsonpath::text = '$.datetime()'::jsonpath::text;
SELECT pg_catalog.jsonpath_send('$.datetime()'::jsonpath);
SELECT '$.a.size()'::jsonpath;
--@ binary
SELECT '$.a.size()'::jsonpath;
SELECT '$.a.size()'::jsonpath::text::jsonpath::text = '$.a.size()'::jsonpath::text;
SELECT pg_catalog.jsonpath_send('$.a.size()'::jsonpath);
SELECT '1 + 2'::jsonpath;
--@ binary
SELECT '1 + 2'::jsonpath;
SELECT '1 + 2'::jsonpath::text::jsonpath::text = '1 + 2'::jsonpath::text;
SELECT pg_catalog.jsonpath_send('1 + 2'::jsonpath);
SELECT '$."key with space"'::jsonpath;
--@ binary
SELECT '$."key with space"'::jsonpath;
SELECT '$."key with space"'::jsonpath::text::jsonpath::text = '$."key with space"'::jsonpath::text;
SELECT pg_catalog.jsonpath_send('$."key with space"'::jsonpath);
SELECT '$[*].keyvalue()'::jsonpath;
--@ binary
SELECT '$[*].keyvalue()'::jsonpath;
SELECT '$[*].keyvalue()'::jsonpath::text::jsonpath::text = '$[*].keyvalue()'::jsonpath::text;
SELECT pg_catalog.jsonpath_send('$[*].keyvalue()'::jsonpath);
SELECT '$ ? (exists (@.a))'::jsonpath;
--@ binary
SELECT '$ ? (exists (@.a))'::jsonpath;
SELECT '$ ? (exists (@.a))'::jsonpath::text::jsonpath::text = '$ ? (exists (@.a))'::jsonpath::text;
SELECT pg_catalog.jsonpath_send('$ ? (exists (@.a))'::jsonpath);
SELECT '$.datetime("YYYY-MM-DD")'::jsonpath;
--@ binary
SELECT '$.datetime("YYYY-MM-DD")'::jsonpath;
SELECT '$.datetime("YYYY-MM-DD")'::jsonpath::text::jsonpath::text = '$.datetime("YYYY-MM-DD")'::jsonpath::text;
SELECT pg_catalog.jsonpath_send('$.datetime("YYYY-MM-DD")'::jsonpath);
SELECT '$.abc[2].c'::jsonpath;
--@ binary
SELECT '$.abc[2].c'::jsonpath;
SELECT '$.abc[2].c'::jsonpath::text::jsonpath::text = '$.abc[2].c'::jsonpath::text;
SELECT pg_catalog.jsonpath_send('$.abc[2].c'::jsonpath);
SELECT ''::jsonpath;
SELECT ' '::jsonpath;
SELECT 'garbage'::jsonpath;
SELECT E'\x01'::jsonpath;
SELECT '$.'::jsonpath;
SELECT '@'::jsonpath;
SELECT '$['::jsonpath;
SELECT '$ ? (@ > )'::jsonpath;
SELECT 'last'::jsonpath;
SELECT '$.a +'::jsonpath;
SELECT '$ like_regex "("'::jsonpath;
SELECT '$.a.b('::jsonpath;
SELECT '$ like_regex "a" flag "z"'::jsonpath;
SELECT '$.**{2 to 1}'::jsonpath;
SELECT '$[1,'::jsonpath;
SELECT 'strict'::jsonpath;
SELECT '$ ? (@ == 1'::jsonpath;
SELECT '$ x'::jsonpath;
SELECT '$.a x'::jsonpath;
SELECT '$.a[*] ?'::jsonpath;
SELECT '$.a[*] ? (@ > 1) x'::jsonpath;
SELECT 'stric'::jsonpath;
SELECT 'strict $.** x'::jsonpath;
SELECT 'lax $[0 '::jsonpath;
SELECT 'lax $[0 to last] x'::jsonpath;
SELECT '$ like_regex '::jsonpath;
SELECT '$ like_regex "^a" flag "i" x'::jsonpath;
SELECT '$.date'::jsonpath;
SELECT '$.datetime() x'::jsonpath;
SELECT '$.a.s'::jsonpath;
SELECT '$.a.size() x'::jsonpath;
SELECT '1 '::jsonpath;
SELECT '1 + 2 x'::jsonpath;
SELECT '$."key wi'::jsonpath;
SELECT '$."key with space" x'::jsonpath;
SELECT '$[*].ke'::jsonpath;
SELECT '$[*].keyvalue() x'::jsonpath;
SELECT '$ ? (exis'::jsonpath;
SELECT '$ ? (exists (@.a)) x'::jsonpath;
SELECT '$.datetime("'::jsonpath;
SELECT '$.datetime("YYYY-MM-DD") x'::jsonpath;
SELECT '$.abc'::jsonpath;
SELECT '$.abc[2].c x'::jsonpath;
SELECT '$.a                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::jsonpath;
SELECT * FROM pg_catalog.pg_input_error_info('$', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.a', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.a[*] ? (@ > 1)', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('strict $.**', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('lax $[0 to last]', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$ like_regex "^a" flag "i"', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.datetime()', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.a.size()', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('1 + 2', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$."key with space"', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$[*].keyvalue()', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$ ? (exists (@.a))', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.datetime("YYYY-MM-DD")', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.abc[2].c', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('@', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$[', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$ ? (@ > )', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('last', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.a +', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$ like_regex "("', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.a.b(', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$ like_regex "a" flag "z"', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.**{2 to 1}', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$[1,', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('strict', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$ ? (@ == 1', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$ x', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.a x', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.a[*] ?', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.a[*] ? (@ > 1) x', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('stric', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('strict $.** x', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('lax $[0 ', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('lax $[0 to last] x', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$ like_regex ', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$ like_regex "^a" flag "i" x', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.date', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.datetime() x', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.a.s', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.a.size() x', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('1 ', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('1 + 2 x', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$."key wi', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$."key with space" x', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$[*].ke', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$[*].keyvalue() x', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$ ? (exis', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$ ? (exists (@.a)) x', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.datetime("', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.datetime("YYYY-MM-DD") x', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.abc', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.abc[2].c x', 'pg_catalog.jsonpath');
SELECT * FROM pg_catalog.pg_input_error_info('$.a                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.jsonpath');
--@ binary
SELECT NULL::jsonpath;
-- macaddr
SELECT '00:00:00:00:00:00'::macaddr;
--@ binary
SELECT '00:00:00:00:00:00'::macaddr;
SELECT '00:00:00:00:00:00'::macaddr::text::macaddr = '00:00:00:00:00:00'::macaddr;
SELECT pg_catalog.macaddr_send('00:00:00:00:00:00'::macaddr);
SELECT 'ff:ff:ff:ff:ff:ff'::macaddr;
--@ binary
SELECT 'ff:ff:ff:ff:ff:ff'::macaddr;
SELECT 'ff:ff:ff:ff:ff:ff'::macaddr::text::macaddr = 'ff:ff:ff:ff:ff:ff'::macaddr;
SELECT pg_catalog.macaddr_send('ff:ff:ff:ff:ff:ff'::macaddr);
SELECT '08:00:2b:01:02:03'::macaddr;
--@ binary
SELECT '08:00:2b:01:02:03'::macaddr;
SELECT '08:00:2b:01:02:03'::macaddr::text::macaddr = '08:00:2b:01:02:03'::macaddr;
SELECT pg_catalog.macaddr_send('08:00:2b:01:02:03'::macaddr);
SELECT '0800.2b01.0203'::macaddr;
--@ binary
SELECT '0800.2b01.0203'::macaddr;
SELECT '0800.2b01.0203'::macaddr::text::macaddr = '0800.2b01.0203'::macaddr;
SELECT pg_catalog.macaddr_send('0800.2b01.0203'::macaddr);
SELECT '08-00-2b-01-02-03'::macaddr;
--@ binary
SELECT '08-00-2b-01-02-03'::macaddr;
SELECT '08-00-2b-01-02-03'::macaddr::text::macaddr = '08-00-2b-01-02-03'::macaddr;
SELECT pg_catalog.macaddr_send('08-00-2b-01-02-03'::macaddr);
SELECT '08002b:010203'::macaddr;
--@ binary
SELECT '08002b:010203'::macaddr;
SELECT '08002b:010203'::macaddr::text::macaddr = '08002b:010203'::macaddr;
SELECT pg_catalog.macaddr_send('08002b:010203'::macaddr);
SELECT ''::macaddr;
SELECT ' '::macaddr;
SELECT 'garbage'::macaddr;
SELECT E'\x01'::macaddr;
SELECT '08:00:2b:01:02'::macaddr;
SELECT '08:00:2b:01:02:03:04'::macaddr;
SELECT 'gg:00:2b:01:02:03'::macaddr;
SELECT '08:00:2b:01:02:3'::macaddr;
SELECT '08:00:2b:01:02:03 x'::macaddr;
SELECT '08002b010203'::macaddr;
SELECT '00:00:00'::macaddr;
SELECT '00:00:00:00:00:00 x'::macaddr;
SELECT 'ff:ff:ff'::macaddr;
SELECT 'ff:ff:ff:ff:ff:ff x'::macaddr;
SELECT '08:00:2b'::macaddr;
SELECT '0800.2b'::macaddr;
SELECT '0800.2b01.0203 x'::macaddr;
SELECT '08-00-2b'::macaddr;
SELECT '08-00-2b-01-02-03 x'::macaddr;
SELECT '08002b'::macaddr;
SELECT '08002b:010203 x'::macaddr;
SELECT 'ff:ff:ff:ff:ff:ff                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::macaddr;
SELECT * FROM pg_catalog.pg_input_error_info('00:00:00:00:00:00', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('ff:ff:ff:ff:ff:ff', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('08:00:2b:01:02:03', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('0800.2b01.0203', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('08-00-2b-01-02-03', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('08002b:010203', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('08:00:2b:01:02', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('08:00:2b:01:02:03:04', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('gg:00:2b:01:02:03', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('08:00:2b:01:02:3', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('08:00:2b:01:02:03 x', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('08002b010203', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('00:00:00', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('00:00:00:00:00:00 x', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('ff:ff:ff', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('ff:ff:ff:ff:ff:ff x', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('08:00:2b', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('0800.2b', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('0800.2b01.0203 x', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('08-00-2b', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('08-00-2b-01-02-03 x', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('08002b', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('08002b:010203 x', 'pg_catalog.macaddr');
SELECT * FROM pg_catalog.pg_input_error_info('ff:ff:ff:ff:ff:ff                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.macaddr');
--@ binary
SELECT NULL::macaddr;
-- macaddr8
SELECT '00:00:00:00:00:00:00:00'::macaddr8;
--@ binary
SELECT '00:00:00:00:00:00:00:00'::macaddr8;
SELECT '00:00:00:00:00:00:00:00'::macaddr8::text::macaddr8 = '00:00:00:00:00:00:00:00'::macaddr8;
SELECT pg_catalog.macaddr8_send('00:00:00:00:00:00:00:00'::macaddr8);
SELECT 'ff:ff:ff:ff:ff:ff:ff:ff'::macaddr8;
--@ binary
SELECT 'ff:ff:ff:ff:ff:ff:ff:ff'::macaddr8;
SELECT 'ff:ff:ff:ff:ff:ff:ff:ff'::macaddr8::text::macaddr8 = 'ff:ff:ff:ff:ff:ff:ff:ff'::macaddr8;
SELECT pg_catalog.macaddr8_send('ff:ff:ff:ff:ff:ff:ff:ff'::macaddr8);
SELECT '08:00:2b:01:02:03:04:05'::macaddr8;
--@ binary
SELECT '08:00:2b:01:02:03:04:05'::macaddr8;
SELECT '08:00:2b:01:02:03:04:05'::macaddr8::text::macaddr8 = '08:00:2b:01:02:03:04:05'::macaddr8;
SELECT pg_catalog.macaddr8_send('08:00:2b:01:02:03:04:05'::macaddr8);
SELECT '08:00:2b:01:02:03'::macaddr8;
--@ binary
SELECT '08:00:2b:01:02:03'::macaddr8;
SELECT '08:00:2b:01:02:03'::macaddr8::text::macaddr8 = '08:00:2b:01:02:03'::macaddr8;
SELECT pg_catalog.macaddr8_send('08:00:2b:01:02:03'::macaddr8);
SELECT '08002b0102030405'::macaddr8;
--@ binary
SELECT '08002b0102030405'::macaddr8;
SELECT '08002b0102030405'::macaddr8::text::macaddr8 = '08002b0102030405'::macaddr8;
SELECT pg_catalog.macaddr8_send('08002b0102030405'::macaddr8);
SELECT ''::macaddr8;
SELECT ' '::macaddr8;
SELECT 'garbage'::macaddr8;
SELECT E'\x01'::macaddr8;
SELECT '08:00:2b:01:02:03:04'::macaddr8;
SELECT '08:00:2b:01:02:03:04:05:06'::macaddr8;
SELECT 'zz:00:2b:01:02:03:04:05'::macaddr8;
SELECT '08002b01020304'::macaddr8;
SELECT '00:00:00:00'::macaddr8;
SELECT '00:00:00:00:00:00:00:00 x'::macaddr8;
SELECT 'ff:ff:ff:ff'::macaddr8;
SELECT 'ff:ff:ff:ff:ff:ff:ff:ff x'::macaddr8;
SELECT '08:00:2b:01'::macaddr8;
SELECT '08:00:2b:01:02:03:04:05 x'::macaddr8;
SELECT '08:00:2b'::macaddr8;
SELECT '08:00:2b:01:02:03 x'::macaddr8;
SELECT '08002b01'::macaddr8;
SELECT '08002b0102030405 x'::macaddr8;
SELECT 'ff:ff:ff:ff:ff:ff:ff:ff                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::macaddr8;
SELECT * FROM pg_catalog.pg_input_error_info('00:00:00:00:00:00:00:00', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('ff:ff:ff:ff:ff:ff:ff:ff', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('08:00:2b:01:02:03:04:05', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('08:00:2b:01:02:03', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('08002b0102030405', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('08:00:2b:01:02:03:04', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('08:00:2b:01:02:03:04:05:06', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('zz:00:2b:01:02:03:04:05', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('08002b01020304', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('00:00:00:00', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('00:00:00:00:00:00:00:00 x', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('ff:ff:ff:ff', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('ff:ff:ff:ff:ff:ff:ff:ff x', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('08:00:2b:01', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('08:00:2b:01:02:03:04:05 x', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('08:00:2b', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('08:00:2b:01:02:03 x', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('08002b01', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('08002b0102030405 x', 'pg_catalog.macaddr8');
SELECT * FROM pg_catalog.pg_input_error_info('ff:ff:ff:ff:ff:ff:ff:ff                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.macaddr8');
--@ binary
SELECT NULL::macaddr8;
-- pg_lsn
SELECT '0/0'::pg_lsn;
--@ binary
SELECT '0/0'::pg_lsn;
SELECT '0/0'::pg_lsn::text::pg_lsn = '0/0'::pg_lsn;
SELECT pg_catalog.pg_lsn_send('0/0'::pg_lsn);
SELECT '0/1'::pg_lsn;
--@ binary
SELECT '0/1'::pg_lsn;
SELECT '0/1'::pg_lsn::text::pg_lsn = '0/1'::pg_lsn;
SELECT pg_catalog.pg_lsn_send('0/1'::pg_lsn);
SELECT 'FFFFFFFF/FFFFFFFF'::pg_lsn;
--@ binary
SELECT 'FFFFFFFF/FFFFFFFF'::pg_lsn;
SELECT 'FFFFFFFF/FFFFFFFF'::pg_lsn::text::pg_lsn = 'FFFFFFFF/FFFFFFFF'::pg_lsn;
SELECT pg_catalog.pg_lsn_send('FFFFFFFF/FFFFFFFF'::pg_lsn);
SELECT '16/B374D848'::pg_lsn;
--@ binary
SELECT '16/B374D848'::pg_lsn;
SELECT '16/B374D848'::pg_lsn::text::pg_lsn = '16/B374D848'::pg_lsn;
SELECT pg_catalog.pg_lsn_send('16/B374D848'::pg_lsn);
SELECT '1/0'::pg_lsn;
--@ binary
SELECT '1/0'::pg_lsn;
SELECT '1/0'::pg_lsn::text::pg_lsn = '1/0'::pg_lsn;
SELECT pg_catalog.pg_lsn_send('1/0'::pg_lsn);
SELECT ''::pg_lsn;
SELECT ' '::pg_lsn;
SELECT 'garbage'::pg_lsn;
SELECT E'\x01'::pg_lsn;
SELECT 'G/0'::pg_lsn;
SELECT '1/'::pg_lsn;
SELECT '/1'::pg_lsn;
SELECT '100000000/0'::pg_lsn;
SELECT '1/100000000'::pg_lsn;
SELECT '0/0 x'::pg_lsn;
SELECT '-1/0'::pg_lsn;
SELECT '0/1 x'::pg_lsn;
SELECT 'FFFFFFFF'::pg_lsn;
SELECT 'FFFFFFFF/FFFFFFFF x'::pg_lsn;
SELECT '16/B3'::pg_lsn;
SELECT '16/B374D848 x'::pg_lsn;
SELECT '1/0 x'::pg_lsn;
SELECT '0/1                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::pg_lsn;
SELECT * FROM pg_catalog.pg_input_error_info('0/0', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('0/1', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('FFFFFFFF/FFFFFFFF', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('16/B374D848', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('1/0', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('G/0', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('1/', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('/1', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('100000000/0', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('1/100000000', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('0/0 x', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('-1/0', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('0/1 x', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('FFFFFFFF', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('FFFFFFFF/FFFFFFFF x', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('16/B3', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('16/B374D848 x', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('1/0 x', 'pg_catalog.pg_lsn');
SELECT * FROM pg_catalog.pg_input_error_info('0/1                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.pg_lsn');
--@ binary
SELECT NULL::pg_lsn;
-- pg_snapshot
SELECT '10:20:10,14,15'::pg_snapshot;
--@ binary
SELECT '10:20:10,14,15'::pg_snapshot;
SELECT '10:20:10,14,15'::pg_snapshot::text::pg_snapshot::text = '10:20:10,14,15'::pg_snapshot::text;
SELECT pg_catalog.pg_snapshot_send('10:20:10,14,15'::pg_snapshot);
SELECT '1:1:'::pg_snapshot;
--@ binary
SELECT '1:1:'::pg_snapshot;
SELECT '1:1:'::pg_snapshot::text::pg_snapshot::text = '1:1:'::pg_snapshot::text;
SELECT pg_catalog.pg_snapshot_send('1:1:'::pg_snapshot);
SELECT '3:3:'::pg_snapshot;
--@ binary
SELECT '3:3:'::pg_snapshot;
SELECT '3:3:'::pg_snapshot::text::pg_snapshot::text = '3:3:'::pg_snapshot::text;
SELECT pg_catalog.pg_snapshot_send('3:3:'::pg_snapshot);
SELECT '100:200:150'::pg_snapshot;
--@ binary
SELECT '100:200:150'::pg_snapshot;
SELECT '100:200:150'::pg_snapshot::text::pg_snapshot::text = '100:200:150'::pg_snapshot::text;
SELECT pg_catalog.pg_snapshot_send('100:200:150'::pg_snapshot);
SELECT ''::pg_snapshot;
SELECT ' '::pg_snapshot;
SELECT 'garbage'::pg_snapshot;
SELECT E'\x01'::pg_snapshot;
SELECT '20:10:'::pg_snapshot;
SELECT '10:20:30'::pg_snapshot;
SELECT '0:0:'::pg_snapshot;
SELECT '10:20:5'::pg_snapshot;
SELECT '10:20:15,14'::pg_snapshot;
SELECT '10:20'::pg_snapshot;
SELECT '10:20:15,15'::pg_snapshot;
SELECT '10:20:x'::pg_snapshot;
SELECT '10:20:1'::pg_snapshot;
SELECT '10:20:10,14,15 x'::pg_snapshot;
SELECT '1:'::pg_snapshot;
SELECT '1:1: x'::pg_snapshot;
SELECT '3:'::pg_snapshot;
SELECT '3:3: x'::pg_snapshot;
SELECT '100:2'::pg_snapshot;
SELECT '100:200:150 x'::pg_snapshot;
SELECT '1:1:                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::pg_snapshot;
SELECT * FROM pg_catalog.pg_input_error_info('10:20:10,14,15', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('1:1:', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('3:3:', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('100:200:150', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('20:10:', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('10:20:30', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('0:0:', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('10:20:5', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('10:20:15,14', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('10:20', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('10:20:15,15', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('10:20:x', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('10:20:1', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('10:20:10,14,15 x', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('1:', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('1:1: x', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('3:', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('3:3: x', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('100:2', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('100:200:150 x', 'pg_catalog.pg_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('1:1:                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.pg_snapshot');
--@ binary
SELECT NULL::pg_snapshot;
-- refcursor
SELECT ''::refcursor;
--@ binary
SELECT ''::refcursor;
SELECT ''::refcursor::text::refcursor::text = ''::refcursor::text;
SELECT pg_catalog.textsend(''::refcursor);
SELECT 'abc'::refcursor;
--@ binary
SELECT 'abc'::refcursor;
SELECT 'abc'::refcursor::text::refcursor::text = 'abc'::refcursor::text;
SELECT pg_catalog.textsend('abc'::refcursor);
SELECT 'unnamed portal'::refcursor;
--@ binary
SELECT 'unnamed portal'::refcursor;
SELECT 'unnamed portal'::refcursor::text::refcursor::text = 'unnamed portal'::refcursor::text;
SELECT pg_catalog.textsend('unnamed portal'::refcursor);
SELECT ' x'::refcursor;
SELECT 'abc x'::refcursor;
SELECT 'unnamed'::refcursor;
SELECT 'unnamed portal x'::refcursor;
SELECT 'abc                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::refcursor;
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.refcursor');
SELECT * FROM pg_catalog.pg_input_error_info('abc', 'pg_catalog.refcursor');
SELECT * FROM pg_catalog.pg_input_error_info('unnamed portal', 'pg_catalog.refcursor');
SELECT * FROM pg_catalog.pg_input_error_info(' x', 'pg_catalog.refcursor');
SELECT * FROM pg_catalog.pg_input_error_info('abc x', 'pg_catalog.refcursor');
SELECT * FROM pg_catalog.pg_input_error_info('unnamed', 'pg_catalog.refcursor');
SELECT * FROM pg_catalog.pg_input_error_info('unnamed portal x', 'pg_catalog.refcursor');
SELECT * FROM pg_catalog.pg_input_error_info('abc                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.refcursor');
--@ binary
SELECT NULL::refcursor;
-- tid
SELECT '(0,0)'::tid;
--@ binary
SELECT '(0,0)'::tid;
SELECT '(0,0)'::tid::text::tid = '(0,0)'::tid;
SELECT pg_catalog.tidsend('(0,0)'::tid);
SELECT '(0,1)'::tid;
--@ binary
SELECT '(0,1)'::tid;
SELECT '(0,1)'::tid::text::tid = '(0,1)'::tid;
SELECT pg_catalog.tidsend('(0,1)'::tid);
SELECT '(4294967295,65535)'::tid;
--@ binary
SELECT '(4294967295,65535)'::tid;
SELECT '(4294967295,65535)'::tid::text::tid = '(4294967295,65535)'::tid;
SELECT pg_catalog.tidsend('(4294967295,65535)'::tid);
SELECT '(1,2)'::tid;
--@ binary
SELECT '(1,2)'::tid;
SELECT '(1,2)'::tid::text::tid = '(1,2)'::tid;
SELECT pg_catalog.tidsend('(1,2)'::tid);
SELECT ''::tid;
SELECT ' '::tid;
SELECT 'garbage'::tid;
SELECT E'\x01'::tid;
SELECT '(4294967296,0)'::tid;
SELECT '(0,65536)'::tid;
SELECT '(-1,0)'::tid;
SELECT '(0)'::tid;
SELECT '(0,1,2)'::tid;
SELECT '(0,1) x'::tid;
SELECT '(0'::tid;
SELECT '(0,0) x'::tid;
SELECT '(42949672'::tid;
SELECT '(4294967295,65535) x'::tid;
SELECT '(1'::tid;
SELECT '(1,2) x'::tid;
SELECT '(0,1)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::tid;
SELECT * FROM pg_catalog.pg_input_error_info('(0,0)', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('(0,1)', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('(4294967295,65535)', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('(1,2)', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('(4294967296,0)', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('(0,65536)', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('(-1,0)', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('(0)', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('(0,1,2)', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('(0,1) x', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('(0', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('(0,0) x', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('(42949672', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('(4294967295,65535) x', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('(1', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('(1,2) x', 'pg_catalog.tid');
SELECT * FROM pg_catalog.pg_input_error_info('(0,1)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.tid');
--@ binary
SELECT NULL::tid;
-- tsquery
SELECT 'a & b'::tsquery;
--@ binary
SELECT 'a & b'::tsquery;
SELECT 'a & b'::tsquery::text::tsquery = 'a & b'::tsquery;
SELECT pg_catalog.tsquerysend('a & b'::tsquery);
SELECT 'a | !b'::tsquery;
--@ binary
SELECT 'a | !b'::tsquery;
SELECT 'a | !b'::tsquery::text::tsquery = 'a | !b'::tsquery;
SELECT pg_catalog.tsquerysend('a | !b'::tsquery);
SELECT 'a <-> b'::tsquery;
--@ binary
SELECT 'a <-> b'::tsquery;
SELECT 'a <-> b'::tsquery::text::tsquery = 'a <-> b'::tsquery;
SELECT pg_catalog.tsquerysend('a <-> b'::tsquery);
SELECT 'a:*'::tsquery;
--@ binary
SELECT 'a:*'::tsquery;
SELECT 'a:*'::tsquery::text::tsquery = 'a:*'::tsquery;
SELECT pg_catalog.tsquerysend('a:*'::tsquery);
SELECT '!a'::tsquery;
--@ binary
SELECT '!a'::tsquery;
SELECT '!a'::tsquery::text::tsquery = '!a'::tsquery;
SELECT pg_catalog.tsquerysend('!a'::tsquery);
SELECT '(a | b) & c <2> d'::tsquery;
--@ binary
SELECT '(a | b) & c <2> d'::tsquery;
SELECT '(a | b) & c <2> d'::tsquery::text::tsquery = '(a | b) & c <2> d'::tsquery;
SELECT pg_catalog.tsquerysend('(a | b) & c <2> d'::tsquery);
SELECT 'x:AB'::tsquery;
--@ binary
SELECT 'x:AB'::tsquery;
SELECT 'x:AB'::tsquery::text::tsquery = 'x:AB'::tsquery;
SELECT pg_catalog.tsquerysend('x:AB'::tsquery);
SELECT '''quoted'''::tsquery;
--@ binary
SELECT '''quoted'''::tsquery;
SELECT '''quoted'''::tsquery::text::tsquery = '''quoted'''::tsquery;
SELECT pg_catalog.tsquerysend('''quoted'''::tsquery);
SELECT '&'::tsquery;
SELECT 'a &'::tsquery;
SELECT ''::tsquery;
SELECT 'a <0> b'::tsquery;
SELECT 'a <16385> b'::tsquery;
SELECT '!!'::tsquery;
SELECT '(a'::tsquery;
SELECT 'a b'::tsquery;
SELECT 'a:Z'::tsquery;
SELECT 'a <-1> b'::tsquery;
SELECT 'a '::tsquery;
SELECT 'a & b x'::tsquery;
SELECT 'a |'::tsquery;
SELECT 'a | !b x'::tsquery;
SELECT 'a <'::tsquery;
SELECT 'a <-> b x'::tsquery;
SELECT 'a:* x'::tsquery;
SELECT '!a x'::tsquery;
SELECT '(a | b) '::tsquery;
SELECT '(a | b) & c <2> d x'::tsquery;
SELECT 'x:'::tsquery;
SELECT 'x:AB x'::tsquery;
SELECT '''quo'::tsquery;
SELECT '''quoted'' x'::tsquery;
SELECT 'a | !b                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::tsquery;
SELECT * FROM pg_catalog.pg_input_error_info('a & b', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('a | !b', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('a <-> b', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('a:*', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('!a', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('(a | b) & c <2> d', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('x:AB', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('''quoted''', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('&', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('a &', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('a <0> b', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('a <16385> b', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('!!', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('(a', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('a b', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('a:Z', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('a <-1> b', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('a ', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('a & b x', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('a |', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('a | !b x', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('a <', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('a <-> b x', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('a:* x', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('!a x', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('(a | b) ', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('(a | b) & c <2> d x', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('x:', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('x:AB x', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('''quo', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('''quoted'' x', 'pg_catalog.tsquery');
SELECT * FROM pg_catalog.pg_input_error_info('a | !b                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.tsquery');
--@ binary
SELECT NULL::tsquery;
-- tsvector
SELECT ''::tsvector;
--@ binary
SELECT ''::tsvector;
SELECT ''::tsvector::text::tsvector = ''::tsvector;
SELECT pg_catalog.tsvectorsend(''::tsvector);
SELECT 'a b c'::tsvector;
--@ binary
SELECT 'a b c'::tsvector;
SELECT 'a b c'::tsvector::text::tsvector = 'a b c'::tsvector;
SELECT pg_catalog.tsvectorsend('a b c'::tsvector);
SELECT 'fat:1A cat:2B,3 sat:4'::tsvector;
--@ binary
SELECT 'fat:1A cat:2B,3 sat:4'::tsvector;
SELECT 'fat:1A cat:2B,3 sat:4'::tsvector::text::tsvector = 'fat:1A cat:2B,3 sat:4'::tsvector;
SELECT pg_catalog.tsvectorsend('fat:1A cat:2B,3 sat:4'::tsvector);
SELECT '''quoted word'':1'::tsvector;
--@ binary
SELECT '''quoted word'':1'::tsvector;
SELECT '''quoted word'':1'::tsvector::text::tsvector = '''quoted word'':1'::tsvector;
SELECT pg_catalog.tsvectorsend('''quoted word'':1'::tsvector);
SELECT 'a:1,2,3 b:4A'::tsvector;
--@ binary
SELECT 'a:1,2,3 b:4A'::tsvector;
SELECT 'a:1,2,3 b:4A'::tsvector::text::tsvector = 'a:1,2,3 b:4A'::tsvector;
SELECT pg_catalog.tsvectorsend('a:1,2,3 b:4A'::tsvector);
SELECT 'é☃'::tsvector;
--@ binary
SELECT 'é☃'::tsvector;
SELECT 'é☃'::tsvector::text::tsvector = 'é☃'::tsvector;
SELECT pg_catalog.tsvectorsend('é☃'::tsvector);
SELECT 'a:0'::tsvector;
SELECT 'a:16384'::tsvector;
SELECT 'a:1Z'::tsvector;
SELECT '''unterminated'::tsvector;
SELECT 'a:'::tsvector;
SELECT 'a:1,'::tsvector;
SELECT ''''::tsvector;
SELECT '\'::tsvector;
SELECT ' x'::tsvector;
SELECT 'a '::tsvector;
SELECT 'a b c x'::tsvector;
SELECT 'fat:1A cat'::tsvector;
SELECT 'fat:1A cat:2B,3 sat:4 x'::tsvector;
SELECT '''quoted'::tsvector;
SELECT '''quoted word'':1 x'::tsvector;
SELECT 'a:1,2,'::tsvector;
SELECT 'a:1,2,3 b:4A x'::tsvector;
SELECT 'é☃ x'::tsvector;
SELECT 'a b c                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::tsvector;
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('a b c', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('fat:1A cat:2B,3 sat:4', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('''quoted word'':1', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('a:1,2,3 b:4A', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('é☃', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('a:0', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('a:16384', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('a:1Z', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('''unterminated', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('a:', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('a:1,', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('''', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('\', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info(' x', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('a ', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('a b c x', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('fat:1A cat', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('fat:1A cat:2B,3 sat:4 x', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('''quoted', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('''quoted word'':1 x', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('a:1,2,', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('a:1,2,3 b:4A x', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('é☃ x', 'pg_catalog.tsvector');
SELECT * FROM pg_catalog.pg_input_error_info('a b c                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.tsvector');
--@ binary
SELECT NULL::tsvector;
-- txid_snapshot
SELECT '10:20:10,14,15'::txid_snapshot;
--@ binary
SELECT '10:20:10,14,15'::txid_snapshot;
SELECT '10:20:10,14,15'::txid_snapshot::text::txid_snapshot::text = '10:20:10,14,15'::txid_snapshot::text;
SELECT pg_catalog.txid_snapshot_send('10:20:10,14,15'::txid_snapshot);
SELECT '1:1:'::txid_snapshot;
--@ binary
SELECT '1:1:'::txid_snapshot;
SELECT '1:1:'::txid_snapshot::text::txid_snapshot::text = '1:1:'::txid_snapshot::text;
SELECT pg_catalog.txid_snapshot_send('1:1:'::txid_snapshot);
SELECT '3:3:'::txid_snapshot;
--@ binary
SELECT '3:3:'::txid_snapshot;
SELECT '3:3:'::txid_snapshot::text::txid_snapshot::text = '3:3:'::txid_snapshot::text;
SELECT pg_catalog.txid_snapshot_send('3:3:'::txid_snapshot);
SELECT '100:200:150'::txid_snapshot;
--@ binary
SELECT '100:200:150'::txid_snapshot;
SELECT '100:200:150'::txid_snapshot::text::txid_snapshot::text = '100:200:150'::txid_snapshot::text;
SELECT pg_catalog.txid_snapshot_send('100:200:150'::txid_snapshot);
SELECT ''::txid_snapshot;
SELECT ' '::txid_snapshot;
SELECT 'garbage'::txid_snapshot;
SELECT E'\x01'::txid_snapshot;
SELECT '20:10:'::txid_snapshot;
SELECT '10:20:30'::txid_snapshot;
SELECT '0:0:'::txid_snapshot;
SELECT '10:20:5'::txid_snapshot;
SELECT '10:20:15,14'::txid_snapshot;
SELECT '10:20'::txid_snapshot;
SELECT '10:20:15,15'::txid_snapshot;
SELECT '10:20:x'::txid_snapshot;
SELECT '10:20:1'::txid_snapshot;
SELECT '10:20:10,14,15 x'::txid_snapshot;
SELECT '1:'::txid_snapshot;
SELECT '1:1: x'::txid_snapshot;
SELECT '3:'::txid_snapshot;
SELECT '3:3: x'::txid_snapshot;
SELECT '100:2'::txid_snapshot;
SELECT '100:200:150 x'::txid_snapshot;
SELECT '1:1:                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::txid_snapshot;
SELECT * FROM pg_catalog.pg_input_error_info('10:20:10,14,15', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('1:1:', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('3:3:', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('100:200:150', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('20:10:', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('10:20:30', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('0:0:', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('10:20:5', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('10:20:15,14', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('10:20', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('10:20:15,15', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('10:20:x', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('10:20:1', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('10:20:10,14,15 x', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('1:', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('1:1: x', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('3:', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('3:3: x', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('100:2', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('100:200:150 x', 'pg_catalog.txid_snapshot');
SELECT * FROM pg_catalog.pg_input_error_info('1:1:                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.txid_snapshot');
--@ binary
SELECT NULL::txid_snapshot;
-- uuid
SELECT '00000000-0000-0000-0000-000000000000'::uuid;
--@ binary
SELECT '00000000-0000-0000-0000-000000000000'::uuid;
SELECT '00000000-0000-0000-0000-000000000000'::uuid::text::uuid = '00000000-0000-0000-0000-000000000000'::uuid;
SELECT pg_catalog.uuid_send('00000000-0000-0000-0000-000000000000'::uuid);
SELECT 'ffffffff-ffff-ffff-ffff-ffffffffffff'::uuid;
--@ binary
SELECT 'ffffffff-ffff-ffff-ffff-ffffffffffff'::uuid;
SELECT 'ffffffff-ffff-ffff-ffff-ffffffffffff'::uuid::text::uuid = 'ffffffff-ffff-ffff-ffff-ffffffffffff'::uuid;
SELECT pg_catalog.uuid_send('ffffffff-ffff-ffff-ffff-ffffffffffff'::uuid);
SELECT 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'::uuid;
--@ binary
SELECT 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'::uuid;
SELECT 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'::uuid::text::uuid = 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'::uuid;
SELECT pg_catalog.uuid_send('a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'::uuid);
SELECT '01890a5d-ac96-774b-bcce-b302099a8057'::uuid;
--@ binary
SELECT '01890a5d-ac96-774b-bcce-b302099a8057'::uuid;
SELECT '01890a5d-ac96-774b-bcce-b302099a8057'::uuid::text::uuid = '01890a5d-ac96-774b-bcce-b302099a8057'::uuid;
SELECT pg_catalog.uuid_send('01890a5d-ac96-774b-bcce-b302099a8057'::uuid);
SELECT '6ba7b810-9dad-11d1-80b4-00c04fd430c8'::uuid;
--@ binary
SELECT '6ba7b810-9dad-11d1-80b4-00c04fd430c8'::uuid;
SELECT '6ba7b810-9dad-11d1-80b4-00c04fd430c8'::uuid::text::uuid = '6ba7b810-9dad-11d1-80b4-00c04fd430c8'::uuid;
SELECT pg_catalog.uuid_send('6ba7b810-9dad-11d1-80b4-00c04fd430c8'::uuid);
SELECT ''::uuid;
SELECT ' '::uuid;
SELECT 'garbage'::uuid;
SELECT E'\x01'::uuid;
SELECT '{a0eebc99-9c0b4ef8-bb6d6bb9-bd380a11}'::uuid;
SELECT 'A0EEBC999C0B4EF8BB6D6BB9BD380A11'::uuid;
SELECT 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a1'::uuid;
SELECT 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a111'::uuid;
SELECT 'g0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'::uuid;
SELECT 'a0ee-bc99-9c0b-4ef8-bb6d-6bb9-bd38-0a11'::uuid;
SELECT '{a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'::uuid;
SELECT 'a0eebc999c0b4ef8bb6d6bb9bd380a11}'::uuid;
SELECT '00000000-0000-0000'::uuid;
SELECT '00000000-0000-0000-0000-000000000000 x'::uuid;
SELECT 'ffffffff-ffff-ffff'::uuid;
SELECT 'ffffffff-ffff-ffff-ffff-ffffffffffff x'::uuid;
SELECT 'a0eebc99-9c0b-4ef8'::uuid;
SELECT 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11 x'::uuid;
SELECT '01890a5d-ac96-774b'::uuid;
SELECT '01890a5d-ac96-774b-bcce-b302099a8057 x'::uuid;
SELECT '6ba7b810-9dad-11d1'::uuid;
SELECT '6ba7b810-9dad-11d1-80b4-00c04fd430c8 x'::uuid;
SELECT 'ffffffff-ffff-ffff-ffff-ffffffffffff                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::uuid;
SELECT * FROM pg_catalog.pg_input_error_info('00000000-0000-0000-0000-000000000000', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('ffffffff-ffff-ffff-ffff-ffffffffffff', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('01890a5d-ac96-774b-bcce-b302099a8057', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('6ba7b810-9dad-11d1-80b4-00c04fd430c8', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('{a0eebc99-9c0b4ef8-bb6d6bb9-bd380a11}', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('A0EEBC999C0B4EF8BB6D6BB9BD380A11', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a1', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a111', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('g0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('a0ee-bc99-9c0b-4ef8-bb6d-6bb9-bd38-0a11', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('{a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('a0eebc999c0b4ef8bb6d6bb9bd380a11}', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('00000000-0000-0000', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('00000000-0000-0000-0000-000000000000 x', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('ffffffff-ffff-ffff', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('ffffffff-ffff-ffff-ffff-ffffffffffff x', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('a0eebc99-9c0b-4ef8', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11 x', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('01890a5d-ac96-774b', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('01890a5d-ac96-774b-bcce-b302099a8057 x', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('6ba7b810-9dad-11d1', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('6ba7b810-9dad-11d1-80b4-00c04fd430c8 x', 'pg_catalog.uuid');
SELECT * FROM pg_catalog.pg_input_error_info('ffffffff-ffff-ffff-ffff-ffffffffffff                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.uuid');
--@ binary
SELECT NULL::uuid;
-- xid
SELECT '0'::xid;
--@ binary
SELECT '0'::xid;
SELECT '0'::xid::text::xid = '0'::xid;
SELECT pg_catalog.xidsend('0'::xid);
SELECT '1'::xid;
--@ binary
SELECT '1'::xid;
SELECT '1'::xid::text::xid = '1'::xid;
SELECT pg_catalog.xidsend('1'::xid);
SELECT '3'::xid;
--@ binary
SELECT '3'::xid;
SELECT '3'::xid::text::xid = '3'::xid;
SELECT pg_catalog.xidsend('3'::xid);
SELECT '4294967295'::xid;
--@ binary
SELECT '4294967295'::xid;
SELECT '4294967295'::xid::text::xid = '4294967295'::xid;
SELECT pg_catalog.xidsend('4294967295'::xid);
SELECT ''::xid;
SELECT ' '::xid;
SELECT 'garbage'::xid;
SELECT E'\x01'::xid;
SELECT '4294967296'::xid;
SELECT '-1'::xid;
SELECT '0 x'::xid;
SELECT '1 x'::xid;
SELECT '3 x'::xid;
SELECT '42949'::xid;
SELECT '4294967295 x'::xid;
SELECT '1                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::xid;
SELECT * FROM pg_catalog.pg_input_error_info('0', 'pg_catalog.xid');
SELECT * FROM pg_catalog.pg_input_error_info('1', 'pg_catalog.xid');
SELECT * FROM pg_catalog.pg_input_error_info('3', 'pg_catalog.xid');
SELECT * FROM pg_catalog.pg_input_error_info('4294967295', 'pg_catalog.xid');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.xid');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.xid');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.xid');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.xid');
SELECT * FROM pg_catalog.pg_input_error_info('4294967296', 'pg_catalog.xid');
SELECT * FROM pg_catalog.pg_input_error_info('-1', 'pg_catalog.xid');
SELECT * FROM pg_catalog.pg_input_error_info('0 x', 'pg_catalog.xid');
SELECT * FROM pg_catalog.pg_input_error_info('1 x', 'pg_catalog.xid');
SELECT * FROM pg_catalog.pg_input_error_info('3 x', 'pg_catalog.xid');
SELECT * FROM pg_catalog.pg_input_error_info('42949', 'pg_catalog.xid');
SELECT * FROM pg_catalog.pg_input_error_info('4294967295 x', 'pg_catalog.xid');
SELECT * FROM pg_catalog.pg_input_error_info('1                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.xid');
--@ binary
SELECT NULL::xid;
-- xid8
SELECT '0'::xid8;
--@ binary
SELECT '0'::xid8;
SELECT '0'::xid8::text::xid8 = '0'::xid8;
SELECT pg_catalog.xid8send('0'::xid8);
SELECT '1'::xid8;
--@ binary
SELECT '1'::xid8;
SELECT '1'::xid8::text::xid8 = '1'::xid8;
SELECT pg_catalog.xid8send('1'::xid8);
SELECT '3'::xid8;
--@ binary
SELECT '3'::xid8;
SELECT '3'::xid8::text::xid8 = '3'::xid8;
SELECT pg_catalog.xid8send('3'::xid8);
SELECT '18446744073709551615'::xid8;
--@ binary
SELECT '18446744073709551615'::xid8;
SELECT '18446744073709551615'::xid8::text::xid8 = '18446744073709551615'::xid8;
SELECT pg_catalog.xid8send('18446744073709551615'::xid8);
SELECT ''::xid8;
SELECT ' '::xid8;
SELECT 'garbage'::xid8;
SELECT E'\x01'::xid8;
SELECT '18446744073709551616'::xid8;
SELECT '-1'::xid8;
SELECT '0 x'::xid8;
SELECT '1 x'::xid8;
SELECT '3 x'::xid8;
SELECT '1844674407'::xid8;
SELECT '18446744073709551615 x'::xid8;
SELECT '1                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::xid8;
SELECT * FROM pg_catalog.pg_input_error_info('0', 'pg_catalog.xid8');
SELECT * FROM pg_catalog.pg_input_error_info('1', 'pg_catalog.xid8');
SELECT * FROM pg_catalog.pg_input_error_info('3', 'pg_catalog.xid8');
SELECT * FROM pg_catalog.pg_input_error_info('18446744073709551615', 'pg_catalog.xid8');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.xid8');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.xid8');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.xid8');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.xid8');
SELECT * FROM pg_catalog.pg_input_error_info('18446744073709551616', 'pg_catalog.xid8');
SELECT * FROM pg_catalog.pg_input_error_info('-1', 'pg_catalog.xid8');
SELECT * FROM pg_catalog.pg_input_error_info('0 x', 'pg_catalog.xid8');
SELECT * FROM pg_catalog.pg_input_error_info('1 x', 'pg_catalog.xid8');
SELECT * FROM pg_catalog.pg_input_error_info('3 x', 'pg_catalog.xid8');
SELECT * FROM pg_catalog.pg_input_error_info('1844674407', 'pg_catalog.xid8');
SELECT * FROM pg_catalog.pg_input_error_info('18446744073709551615 x', 'pg_catalog.xid8');
SELECT * FROM pg_catalog.pg_input_error_info('1                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.xid8');
--@ binary
SELECT NULL::xid8;
-- xml
SELECT '<a/>'::xml;
--@ binary
SELECT '<a/>'::xml;
SELECT '<a/>'::xml::text::xml::text = '<a/>'::xml::text;
SELECT pg_catalog.xml_send('<a/>'::xml);
SELECT '<a b="1">text</a>'::xml;
--@ binary
SELECT '<a b="1">text</a>'::xml;
SELECT '<a b="1">text</a>'::xml::text::xml::text = '<a b="1">text</a>'::xml::text;
SELECT pg_catalog.xml_send('<a b="1">text</a>'::xml);
SELECT 'plain text'::xml;
--@ binary
SELECT 'plain text'::xml;
SELECT 'plain text'::xml::text::xml::text = 'plain text'::xml::text;
SELECT pg_catalog.xml_send('plain text'::xml);
SELECT '<?xml version="1.0"?><r><s>1</s></r>'::xml;
--@ binary
SELECT '<?xml version="1.0"?><r><s>1</s></r>'::xml;
SELECT '<?xml version="1.0"?><r><s>1</s></r>'::xml::text::xml::text = '<?xml version="1.0"?><r><s>1</s></r>'::xml::text;
SELECT pg_catalog.xml_send('<?xml version="1.0"?><r><s>1</s></r>'::xml);
SELECT '<a><b>1</b><b>2</b></a>'::xml;
--@ binary
SELECT '<a><b>1</b><b>2</b></a>'::xml;
SELECT '<a><b>1</b><b>2</b></a>'::xml::text::xml::text = '<a><b>1</b><b>2</b></a>'::xml::text;
SELECT pg_catalog.xml_send('<a><b>1</b><b>2</b></a>'::xml);
SELECT ''::xml;
--@ binary
SELECT ''::xml;
SELECT ''::xml::text::xml::text = ''::xml::text;
SELECT pg_catalog.xml_send(''::xml);
SELECT '<a>'::xml;
SELECT '<a></b>'::xml;
SELECT '<?xml version="2.0"?><a/>'::xml;
SELECT '&bad;'::xml;
SELECT '<a b=1/>'::xml;
SELECT '<!DOCTYPE a><a/>'::xml;
SELECT '<'::xml;
SELECT '<a'::xml;
SELECT '<a/> x'::xml;
SELECT '<a b="1"'::xml;
SELECT '<a b="1">text</a> x'::xml;
SELECT 'plain'::xml;
SELECT 'plain text x'::xml;
SELECT '<?xml version="1.0'::xml;
SELECT '<?xml version="1.0"?><r><s>1</s></r> x'::xml;
SELECT '<a><b>1</b>'::xml;
SELECT '<a><b>1</b><b>2</b></a> x'::xml;
SELECT ' x'::xml;
SELECT '<a b="1">text</a>                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::xml;
SELECT * FROM pg_catalog.pg_input_error_info('<a/>', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<a b="1">text</a>', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('plain text', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<?xml version="1.0"?><r><s>1</s></r>', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<a><b>1</b><b>2</b></a>', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<a>', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<a></b>', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<?xml version="2.0"?><a/>', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('&bad;', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<a b=1/>', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<!DOCTYPE a><a/>', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<a', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<a/> x', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<a b="1"', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<a b="1">text</a> x', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('plain', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('plain text x', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<?xml version="1.0', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<?xml version="1.0"?><r><s>1</s></r> x', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<a><b>1</b>', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<a><b>1</b><b>2</b></a> x', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info(' x', 'pg_catalog.xml');
SELECT * FROM pg_catalog.pg_input_error_info('<a b="1">text</a>                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.xml');
--@ binary
SELECT NULL::xml;
