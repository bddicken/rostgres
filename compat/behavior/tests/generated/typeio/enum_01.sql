-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Type input and output by category, enum (1 of 1): 36 statements.
-- From gen_enum to gen_enum.
--@ errors unchecked

CREATE TYPE gen_enum AS ENUM ('red', 'orange', 'yellow', 'green');

-- gen_enum
SELECT 'red'::gen_enum;
--@ binary
SELECT 'red'::gen_enum;
SELECT 'red'::gen_enum::text::gen_enum = 'red'::gen_enum;
SELECT pg_catalog.enum_send('red'::gen_enum);
SELECT 'green'::gen_enum;
--@ binary
SELECT 'green'::gen_enum;
SELECT 'green'::gen_enum::text::gen_enum = 'green'::gen_enum;
SELECT pg_catalog.enum_send('green'::gen_enum);
SELECT 'orange'::gen_enum;
--@ binary
SELECT 'orange'::gen_enum;
SELECT 'orange'::gen_enum::text::gen_enum = 'orange'::gen_enum;
SELECT pg_catalog.enum_send('orange'::gen_enum);
SELECT 'purple'::gen_enum;
SELECT ''::gen_enum;
SELECT 'RED'::gen_enum;
SELECT 'red '::gen_enum;
SELECT 'red x'::gen_enum;
SELECT 'gr'::gen_enum;
SELECT 'green x'::gen_enum;
SELECT 'ora'::gen_enum;
SELECT 'orange x'::gen_enum;
SELECT 'green                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::gen_enum;
SELECT * FROM pg_catalog.pg_input_error_info('red', 'gen_enum');
SELECT * FROM pg_catalog.pg_input_error_info('green', 'gen_enum');
SELECT * FROM pg_catalog.pg_input_error_info('orange', 'gen_enum');
SELECT * FROM pg_catalog.pg_input_error_info('purple', 'gen_enum');
SELECT * FROM pg_catalog.pg_input_error_info('', 'gen_enum');
SELECT * FROM pg_catalog.pg_input_error_info('RED', 'gen_enum');
SELECT * FROM pg_catalog.pg_input_error_info('red ', 'gen_enum');
SELECT * FROM pg_catalog.pg_input_error_info('red x', 'gen_enum');
SELECT * FROM pg_catalog.pg_input_error_info('gr', 'gen_enum');
SELECT * FROM pg_catalog.pg_input_error_info('green x', 'gen_enum');
SELECT * FROM pg_catalog.pg_input_error_info('ora', 'gen_enum');
SELECT * FROM pg_catalog.pg_input_error_info('orange x', 'gen_enum');
SELECT * FROM pg_catalog.pg_input_error_info('green                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'gen_enum');
--@ binary
SELECT NULL::gen_enum;
