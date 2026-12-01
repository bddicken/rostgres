-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Type input and output by category, array (3 of 3): 226 statements.
-- From _xid8 to oidvector.
--@ errors unchecked

-- _xid8
SELECT '{}'::_xid8;
--@ binary
SELECT '{}'::_xid8;
SELECT '{}'::_xid8::text::_xid8::text = '{}'::_xid8::text;
SELECT pg_catalog.array_send('{}'::_xid8);
SELECT '{0,1}'::_xid8;
--@ binary
SELECT '{0,1}'::_xid8;
SELECT '{0,1}'::_xid8::text::_xid8::text = '{0,1}'::_xid8::text;
SELECT pg_catalog.array_send('{0,1}'::_xid8);
SELECT '{{0},{1}}'::_xid8;
--@ binary
SELECT '{{0},{1}}'::_xid8;
SELECT '{{0},{1}}'::_xid8::text::_xid8::text = '{{0},{1}}'::_xid8::text;
SELECT pg_catalog.array_send('{{0},{1}}'::_xid8);
SELECT '{NULL,0}'::_xid8;
--@ binary
SELECT '{NULL,0}'::_xid8;
SELECT '{NULL,0}'::_xid8::text::_xid8::text = '{NULL,0}'::_xid8::text;
SELECT pg_catalog.array_send('{NULL,0}'::_xid8);
SELECT '[0:1]={0,1}'::_xid8;
--@ binary
SELECT '[0:1]={0,1}'::_xid8;
SELECT '[0:1]={0,1}'::_xid8::text::_xid8::text = '[0:1]={0,1}'::_xid8::text;
SELECT pg_catalog.array_send('[0:1]={0,1}'::_xid8);
SELECT ''::_xid8;
SELECT '{'::_xid8;
SELECT '{1'::_xid8;
SELECT '{{1},2}'::_xid8;
SELECT '{1}}'::_xid8;
SELECT '1'::_xid8;
SELECT '{1,,2}'::_xid8;
SELECT '[1:0]={}'::_xid8;
SELECT '[2147483647:2147483647]={1}'::_xid8;
SELECT '{{1,2},{3}}'::_xid8;
SELECT '[1:2]={1}'::_xid8;
SELECT '{1} x'::_xid8;
SELECT '[0:1]={1,2'::_xid8;
SELECT '{{{{{{{1}}}}}}}'::_xid8;
SELECT '{NULL'::_xid8;
SELECT '{"a}'::_xid8;
SELECT '{} x'::_xid8;
SELECT '{0'::_xid8;
SELECT '{0,1} x'::_xid8;
SELECT '{{0}'::_xid8;
SELECT '{{0},{1}} x'::_xid8;
SELECT '{NUL'::_xid8;
SELECT '{NULL,0} x'::_xid8;
SELECT '[0:1]'::_xid8;
SELECT '[0:1]={0,1} x'::_xid8;
SELECT '{0,1}                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::_xid8;
SELECT * FROM pg_catalog.pg_input_error_info('{}', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{0,1}', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{{0},{1}}', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{NULL,0}', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('[0:1]={0,1}', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{1', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{{1},2}', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{1}}', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('1', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{1,,2}', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('[1:0]={}', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('[2147483647:2147483647]={1}', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{{1,2},{3}}', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('[1:2]={1}', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{1} x', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('[0:1]={1,2', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{{{{{{{1}}}}}}}', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{NULL', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{"a}', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{} x', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{0', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{0,1} x', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{{0}', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{{0},{1}} x', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{NUL', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{NULL,0} x', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('[0:1]', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('[0:1]={0,1} x', 'pg_catalog._xid8');
SELECT * FROM pg_catalog.pg_input_error_info('{0,1}                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog._xid8');
--@ binary
SELECT NULL::_xid8;
-- _xml
SELECT '{}'::_xml;
--@ binary
SELECT '{}'::_xml;
SELECT '{}'::_xml::text::_xml::text = '{}'::_xml::text;
SELECT pg_catalog.array_send('{}'::_xml);
SELECT '{<a/>,"<a b=\"1\">text</a>"}'::_xml;
--@ binary
SELECT '{<a/>,"<a b=\"1\">text</a>"}'::_xml;
SELECT '{<a/>,"<a b=\"1\">text</a>"}'::_xml::text::_xml::text = '{<a/>,"<a b=\"1\">text</a>"}'::_xml::text;
SELECT pg_catalog.array_send('{<a/>,"<a b=\"1\">text</a>"}'::_xml);
SELECT '{{<a/>},{"<a b=\"1\">text</a>"}}'::_xml;
--@ binary
SELECT '{{<a/>},{"<a b=\"1\">text</a>"}}'::_xml;
SELECT '{{<a/>},{"<a b=\"1\">text</a>"}}'::_xml::text::_xml::text = '{{<a/>},{"<a b=\"1\">text</a>"}}'::_xml::text;
SELECT pg_catalog.array_send('{{<a/>},{"<a b=\"1\">text</a>"}}'::_xml);
SELECT '{NULL,<a/>}'::_xml;
--@ binary
SELECT '{NULL,<a/>}'::_xml;
SELECT '{NULL,<a/>}'::_xml::text::_xml::text = '{NULL,<a/>}'::_xml::text;
SELECT pg_catalog.array_send('{NULL,<a/>}'::_xml);
SELECT '[0:1]={<a/>,"<a b=\"1\">text</a>"}'::_xml;
--@ binary
SELECT '[0:1]={<a/>,"<a b=\"1\">text</a>"}'::_xml;
SELECT '[0:1]={<a/>,"<a b=\"1\">text</a>"}'::_xml::text::_xml::text = '[0:1]={<a/>,"<a b=\"1\">text</a>"}'::_xml::text;
SELECT pg_catalog.array_send('[0:1]={<a/>,"<a b=\"1\">text</a>"}'::_xml);
SELECT ''::_xml;
SELECT '{'::_xml;
SELECT '{1'::_xml;
SELECT '{{1},2}'::_xml;
SELECT '{1}}'::_xml;
SELECT '1'::_xml;
SELECT '{1,,2}'::_xml;
SELECT '[1:0]={}'::_xml;
SELECT '[2147483647:2147483647]={1}'::_xml;
SELECT '{{1,2},{3}}'::_xml;
SELECT '[1:2]={1}'::_xml;
SELECT '{1} x'::_xml;
SELECT '[0:1]={1,2'::_xml;
SELECT '{{{{{{{1}}}}}}}'::_xml;
SELECT '{NULL'::_xml;
SELECT '{"a}'::_xml;
SELECT '{} x'::_xml;
SELECT '{<a/>,"<a b=\"'::_xml;
SELECT '{<a/>,"<a b=\"1\">text</a>"} x'::_xml;
SELECT '{{<a/>},{"<a b=\'::_xml;
SELECT '{{<a/>},{"<a b=\"1\">text</a>"}} x'::_xml;
SELECT '{NULL,<a/>} x'::_xml;
SELECT '[0:1]={<a/>,"<a b'::_xml;
SELECT '[0:1]={<a/>,"<a b=\"1\">text</a>"} x'::_xml;
SELECT '{<a/>,"<a b=\"1\">text</a>"}                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::_xml;
SELECT * FROM pg_catalog.pg_input_error_info('{}', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{<a/>,"<a b=\"1\">text</a>"}', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{{<a/>},{"<a b=\"1\">text</a>"}}', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{NULL,<a/>}', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('[0:1]={<a/>,"<a b=\"1\">text</a>"}', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{1', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{{1},2}', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{1}}', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('1', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{1,,2}', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('[1:0]={}', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('[2147483647:2147483647]={1}', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{{1,2},{3}}', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('[1:2]={1}', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{1} x', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('[0:1]={1,2', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{{{{{{{1}}}}}}}', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{NULL', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{"a}', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{} x', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{<a/>,"<a b=\"', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{<a/>,"<a b=\"1\">text</a>"} x', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{{<a/>},{"<a b=\', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{{<a/>},{"<a b=\"1\">text</a>"}} x', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{NULL,<a/>} x', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('[0:1]={<a/>,"<a b', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('[0:1]={<a/>,"<a b=\"1\">text</a>"} x', 'pg_catalog._xml');
SELECT * FROM pg_catalog.pg_input_error_info('{<a/>,"<a b=\"1\">text</a>"}                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog._xml');
--@ binary
SELECT NULL::_xml;
-- int2vector
SELECT ''::int2vector;
--@ binary
SELECT ''::int2vector;
SELECT ''::int2vector::text::int2vector::text = ''::int2vector::text;
SELECT pg_catalog.int2vectorsend(''::int2vector);
SELECT '1 2 3'::int2vector;
--@ binary
SELECT '1 2 3'::int2vector;
SELECT '1 2 3'::int2vector::text::int2vector::text = '1 2 3'::int2vector::text;
SELECT pg_catalog.int2vectorsend('1 2 3'::int2vector);
SELECT '-1 0 32767'::int2vector;
--@ binary
SELECT '-1 0 32767'::int2vector;
SELECT '-1 0 32767'::int2vector::text::int2vector::text = '-1 0 32767'::int2vector::text;
SELECT pg_catalog.int2vectorsend('-1 0 32767'::int2vector);
SELECT '1 x'::int2vector;
SELECT '32768'::int2vector;
SELECT '1,2'::int2vector;
SELECT ' 1  2 '::int2vector;
SELECT ' x'::int2vector;
SELECT '1 '::int2vector;
SELECT '1 2 3 x'::int2vector;
SELECT '-1 0 '::int2vector;
SELECT '-1 0 32767 x'::int2vector;
SELECT '1 2 3                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::int2vector;
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.int2vector');
SELECT * FROM pg_catalog.pg_input_error_info('1 2 3', 'pg_catalog.int2vector');
SELECT * FROM pg_catalog.pg_input_error_info('-1 0 32767', 'pg_catalog.int2vector');
SELECT * FROM pg_catalog.pg_input_error_info('1 x', 'pg_catalog.int2vector');
SELECT * FROM pg_catalog.pg_input_error_info('32768', 'pg_catalog.int2vector');
SELECT * FROM pg_catalog.pg_input_error_info('1,2', 'pg_catalog.int2vector');
SELECT * FROM pg_catalog.pg_input_error_info(' 1  2 ', 'pg_catalog.int2vector');
SELECT * FROM pg_catalog.pg_input_error_info(' x', 'pg_catalog.int2vector');
SELECT * FROM pg_catalog.pg_input_error_info('1 ', 'pg_catalog.int2vector');
SELECT * FROM pg_catalog.pg_input_error_info('1 2 3 x', 'pg_catalog.int2vector');
SELECT * FROM pg_catalog.pg_input_error_info('-1 0 ', 'pg_catalog.int2vector');
SELECT * FROM pg_catalog.pg_input_error_info('-1 0 32767 x', 'pg_catalog.int2vector');
SELECT * FROM pg_catalog.pg_input_error_info('1 2 3                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.int2vector');
--@ binary
SELECT NULL::int2vector;
-- oidvector
SELECT ''::oidvector;
--@ binary
SELECT ''::oidvector;
SELECT ''::oidvector::text::oidvector = ''::oidvector;
SELECT pg_catalog.oidvectorsend(''::oidvector);
SELECT '23 25'::oidvector;
--@ binary
SELECT '23 25'::oidvector;
SELECT '23 25'::oidvector::text::oidvector = '23 25'::oidvector;
SELECT pg_catalog.oidvectorsend('23 25'::oidvector);
SELECT '4294967295 0'::oidvector;
--@ binary
SELECT '4294967295 0'::oidvector;
SELECT '4294967295 0'::oidvector::text::oidvector = '4294967295 0'::oidvector;
SELECT pg_catalog.oidvectorsend('4294967295 0'::oidvector);
SELECT '-1'::oidvector;
SELECT 'x'::oidvector;
SELECT '4294967296'::oidvector;
SELECT '1,2'::oidvector;
SELECT ' x'::oidvector;
SELECT '23'::oidvector;
SELECT '23 25 x'::oidvector;
SELECT '429496'::oidvector;
SELECT '4294967295 0 x'::oidvector;
SELECT '23 25                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::oidvector;
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.oidvector');
SELECT * FROM pg_catalog.pg_input_error_info('23 25', 'pg_catalog.oidvector');
SELECT * FROM pg_catalog.pg_input_error_info('4294967295 0', 'pg_catalog.oidvector');
SELECT * FROM pg_catalog.pg_input_error_info('-1', 'pg_catalog.oidvector');
SELECT * FROM pg_catalog.pg_input_error_info('x', 'pg_catalog.oidvector');
SELECT * FROM pg_catalog.pg_input_error_info('4294967296', 'pg_catalog.oidvector');
SELECT * FROM pg_catalog.pg_input_error_info('1,2', 'pg_catalog.oidvector');
SELECT * FROM pg_catalog.pg_input_error_info(' x', 'pg_catalog.oidvector');
SELECT * FROM pg_catalog.pg_input_error_info('23', 'pg_catalog.oidvector');
SELECT * FROM pg_catalog.pg_input_error_info('23 25 x', 'pg_catalog.oidvector');
SELECT * FROM pg_catalog.pg_input_error_info('429496', 'pg_catalog.oidvector');
SELECT * FROM pg_catalog.pg_input_error_info('4294967295 0 x', 'pg_catalog.oidvector');
SELECT * FROM pg_catalog.pg_input_error_info('23 25                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.oidvector');
--@ binary
SELECT NULL::oidvector;
