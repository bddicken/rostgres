-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Type input and output by category, network (1 of 1): 194 statements.
-- From cidr to inet.
--@ errors unchecked

-- cidr
SELECT '0.0.0.0/0'::cidr;
--@ binary
SELECT '0.0.0.0/0'::cidr;
SELECT '0.0.0.0/0'::cidr::text::cidr::text = '0.0.0.0/0'::cidr::text;
SELECT pg_catalog.cidr_send('0.0.0.0/0'::cidr);
SELECT '192.168.1.0/24'::cidr;
--@ binary
SELECT '192.168.1.0/24'::cidr;
SELECT '192.168.1.0/24'::cidr::text::cidr::text = '192.168.1.0/24'::cidr::text;
SELECT pg_catalog.cidr_send('192.168.1.0/24'::cidr);
SELECT '10/8'::cidr;
--@ binary
SELECT '10/8'::cidr;
SELECT '10/8'::cidr::text::cidr::text = '10/8'::cidr::text;
SELECT pg_catalog.cidr_send('10/8'::cidr);
SELECT '255.255.255.255/32'::cidr;
--@ binary
SELECT '255.255.255.255/32'::cidr;
SELECT '255.255.255.255/32'::cidr::text::cidr::text = '255.255.255.255/32'::cidr::text;
SELECT pg_catalog.cidr_send('255.255.255.255/32'::cidr);
SELECT '::/0'::cidr;
--@ binary
SELECT '::/0'::cidr;
SELECT '::/0'::cidr::text::cidr::text = '::/0'::cidr::text;
SELECT pg_catalog.cidr_send('::/0'::cidr);
SELECT '2001:db8::/32'::cidr;
--@ binary
SELECT '2001:db8::/32'::cidr;
SELECT '2001:db8::/32'::cidr::text::cidr::text = '2001:db8::/32'::cidr::text;
SELECT pg_catalog.cidr_send('2001:db8::/32'::cidr);
SELECT '::1/128'::cidr;
--@ binary
SELECT '::1/128'::cidr;
SELECT '::1/128'::cidr::text::cidr::text = '::1/128'::cidr::text;
SELECT pg_catalog.cidr_send('::1/128'::cidr);
SELECT ''::cidr;
SELECT ' '::cidr;
SELECT 'garbage'::cidr;
SELECT E'\x01'::cidr;
SELECT '192.168.1.1/24'::cidr;
SELECT '10.0.0.0/7'::cidr;
SELECT '1.2.3.4/33'::cidr;
SELECT '10'::cidr;
SELECT '2001:db8::1/32'::cidr;
SELECT '::/129'::cidr;
SELECT '0.0.'::cidr;
SELECT '0.0.0.0/0 x'::cidr;
SELECT '192.168'::cidr;
SELECT '192.168.1.0/24 x'::cidr;
SELECT '10/8 x'::cidr;
SELECT '255.255.2'::cidr;
SELECT '255.255.255.255/32 x'::cidr;
SELECT '::'::cidr;
SELECT '::/0 x'::cidr;
SELECT '2001:d'::cidr;
SELECT '2001:db8::/32 x'::cidr;
SELECT '::1'::cidr;
SELECT '::1/128 x'::cidr;
SELECT '192.168.1.0/24                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::cidr;
SELECT * FROM pg_catalog.pg_input_error_info('0.0.0.0/0', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('192.168.1.0/24', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('10/8', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('255.255.255.255/32', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('::/0', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('2001:db8::/32', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('::1/128', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('192.168.1.1/24', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('10.0.0.0/7', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('1.2.3.4/33', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('10', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('2001:db8::1/32', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('::/129', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('0.0.', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('0.0.0.0/0 x', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('192.168', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('192.168.1.0/24 x', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('10/8 x', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('255.255.2', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('255.255.255.255/32 x', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('::', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('::/0 x', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('2001:d', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('2001:db8::/32 x', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('::1', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('::1/128 x', 'pg_catalog.cidr');
SELECT * FROM pg_catalog.pg_input_error_info('192.168.1.0/24                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.cidr');
--@ binary
SELECT NULL::cidr;
-- inet
SELECT '0.0.0.0'::inet;
--@ binary
SELECT '0.0.0.0'::inet;
SELECT '0.0.0.0'::inet::text::inet = '0.0.0.0'::inet;
SELECT pg_catalog.inet_send('0.0.0.0'::inet);
SELECT '192.168.1.1/24'::inet;
--@ binary
SELECT '192.168.1.1/24'::inet;
SELECT '192.168.1.1/24'::inet::text::inet = '192.168.1.1/24'::inet;
SELECT pg_catalog.inet_send('192.168.1.1/24'::inet);
SELECT '255.255.255.255'::inet;
--@ binary
SELECT '255.255.255.255'::inet;
SELECT '255.255.255.255'::inet::text::inet = '255.255.255.255'::inet;
SELECT pg_catalog.inet_send('255.255.255.255'::inet);
SELECT '10.0.0.0/8'::inet;
--@ binary
SELECT '10.0.0.0/8'::inet;
SELECT '10.0.0.0/8'::inet::text::inet = '10.0.0.0/8'::inet;
SELECT pg_catalog.inet_send('10.0.0.0/8'::inet);
SELECT '::'::inet;
--@ binary
SELECT '::'::inet;
SELECT '::'::inet::text::inet = '::'::inet;
SELECT pg_catalog.inet_send('::'::inet);
SELECT '::1'::inet;
--@ binary
SELECT '::1'::inet;
SELECT '::1'::inet::text::inet = '::1'::inet;
SELECT pg_catalog.inet_send('::1'::inet);
SELECT '2001:db8::ff00:42:8329/64'::inet;
--@ binary
SELECT '2001:db8::ff00:42:8329/64'::inet;
SELECT '2001:db8::ff00:42:8329/64'::inet::text::inet = '2001:db8::ff00:42:8329/64'::inet;
SELECT pg_catalog.inet_send('2001:db8::ff00:42:8329/64'::inet);
SELECT 'ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff/128'::inet;
--@ binary
SELECT 'ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff/128'::inet;
SELECT 'ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff/128'::inet::text::inet = 'ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff/128'::inet;
SELECT pg_catalog.inet_send('ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff/128'::inet);
SELECT '::ffff:1.2.3.4/120'::inet;
--@ binary
SELECT '::ffff:1.2.3.4/120'::inet;
SELECT '::ffff:1.2.3.4/120'::inet::text::inet = '::ffff:1.2.3.4/120'::inet;
SELECT pg_catalog.inet_send('::ffff:1.2.3.4/120'::inet);
SELECT ''::inet;
SELECT ' '::inet;
SELECT 'garbage'::inet;
SELECT E'\x01'::inet;
SELECT '256.0.0.0'::inet;
SELECT '1.2.3.4/33'::inet;
SELECT '1.2.3'::inet;
SELECT '1.2.3.4.5'::inet;
SELECT '::1/129'::inet;
SELECT ':::'::inet;
SELECT '1.2.3.4/24 x'::inet;
SELECT '01.02.03.04'::inet;
SELECT '1.2.3.4/-1'::inet;
SELECT '::ffff:1.2.3.4.5'::inet;
SELECT '1:2:3:4:5:6:7:8:9'::inet;
SELECT '0.0'::inet;
SELECT '0.0.0.0 x'::inet;
SELECT '192.168'::inet;
SELECT '192.168.1.1/24 x'::inet;
SELECT '255.255'::inet;
SELECT '255.255.255.255 x'::inet;
SELECT '10.0.'::inet;
SELECT '10.0.0.0/8 x'::inet;
SELECT ':: x'::inet;
SELECT '::1 x'::inet;
SELECT '2001:db8::ff'::inet;
SELECT '2001:db8::ff00:42:8329/64 x'::inet;
SELECT 'ffff:ffff:ffff:ffff:f'::inet;
SELECT 'ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff/128 x'::inet;
SELECT '::ffff:1.'::inet;
SELECT '::ffff:1.2.3.4/120 x'::inet;
SELECT '192.168.1.1/24                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::inet;
SELECT * FROM pg_catalog.pg_input_error_info('0.0.0.0', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('192.168.1.1/24', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('255.255.255.255', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('10.0.0.0/8', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('::', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('::1', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('2001:db8::ff00:42:8329/64', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff/128', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('::ffff:1.2.3.4/120', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('256.0.0.0', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('1.2.3.4/33', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('1.2.3', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('1.2.3.4.5', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('::1/129', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info(':::', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('1.2.3.4/24 x', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('01.02.03.04', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('1.2.3.4/-1', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('::ffff:1.2.3.4.5', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('1:2:3:4:5:6:7:8:9', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('0.0', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('0.0.0.0 x', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('192.168', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('192.168.1.1/24 x', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('255.255', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('255.255.255.255 x', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('10.0.', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('10.0.0.0/8 x', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info(':: x', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('::1 x', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('2001:db8::ff', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('2001:db8::ff00:42:8329/64 x', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('ffff:ffff:ffff:ffff:f', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff/128 x', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('::ffff:1.', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('::ffff:1.2.3.4/120 x', 'pg_catalog.inet');
SELECT * FROM pg_catalog.pg_input_error_info('192.168.1.1/24                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.inet');
--@ binary
SELECT NULL::inet;
