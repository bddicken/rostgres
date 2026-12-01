-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Type input and output by category, bool (1 of 1): 51 statements.
-- From bool to bool.
--@ errors unchecked

-- bool
SELECT 't'::bool;
--@ binary
SELECT 't'::bool;
SELECT 't'::bool::text::bool = 't'::bool;
SELECT pg_catalog.boolsend('t'::bool);
SELECT 'f'::bool;
--@ binary
SELECT 'f'::bool;
SELECT 'f'::bool::text::bool = 'f'::bool;
SELECT pg_catalog.boolsend('f'::bool);
SELECT ''::bool;
SELECT ' '::bool;
SELECT 'garbage'::bool;
SELECT E'\x01'::bool;
SELECT 'tru'::bool;
SELECT 'truex'::bool;
SELECT 'maybe'::bool;
SELECT '2'::bool;
SELECT ' t '::bool;
SELECT 'on'::bool;
SELECT 'OFF'::bool;
SELECT '1'::bool;
SELECT '0'::bool;
SELECT 'y'::bool;
SELECT 'no'::bool;
SELECT 'of'::bool;
SELECT 'yes please'::bool;
SELECT 't x'::bool;
SELECT 'f x'::bool;
SELECT 'f                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::bool;
SELECT * FROM pg_catalog.pg_input_error_info('t', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('f', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('tru', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('truex', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('maybe', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('2', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info(' t ', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('on', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('OFF', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('1', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('0', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('y', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('no', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('of', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('yes please', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('t x', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('f x', 'pg_catalog.bool');
SELECT * FROM pg_catalog.pg_input_error_info('f                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.bool');
--@ binary
SELECT NULL::bool;
