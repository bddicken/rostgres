-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Type input and output by category, bitstring (1 of 1): 150 statements.
-- From bit to varbit.
--@ errors unchecked

-- bit
SELECT ''::"bit";
--@ binary
SELECT ''::"bit";
SELECT ''::"bit"::text::"bit" = ''::"bit";
SELECT pg_catalog.bit_send(''::"bit");
SELECT ''::"bit"(3);
SELECT '0'::"bit";
--@ binary
SELECT '0'::"bit";
SELECT '0'::"bit"::text::"bit" = '0'::"bit";
SELECT pg_catalog.bit_send('0'::"bit");
SELECT '0'::"bit"(3);
SELECT '1'::"bit";
--@ binary
SELECT '1'::"bit";
SELECT '1'::"bit"::text::"bit" = '1'::"bit";
SELECT pg_catalog.bit_send('1'::"bit");
SELECT '1'::"bit"(3);
SELECT '10101010'::"bit";
--@ binary
SELECT '10101010'::"bit";
SELECT '10101010'::"bit"::text::"bit" = '10101010'::"bit";
SELECT pg_catalog.bit_send('10101010'::"bit");
SELECT '10101010'::"bit"(3);
SELECT '1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000'::"bit";
--@ binary
SELECT '1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000'::"bit";
SELECT '1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000'::"bit"::text::"bit" = '1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000'::"bit";
SELECT pg_catalog.bit_send('1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000'::"bit");
SELECT '1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000'::"bit"(3);
SELECT '11110000'::"bit";
--@ binary
SELECT '11110000'::"bit";
SELECT '11110000'::"bit"::text::"bit" = '11110000'::"bit";
SELECT pg_catalog.bit_send('11110000'::"bit");
SELECT '11110000'::"bit"(3);
SELECT '2'::"bit";
SELECT 'x1F'::"bit";
SELECT 'X1f'::"bit";
SELECT 'b101'::"bit";
SELECT '10 1'::"bit";
SELECT 'x'::"bit";
SELECT 'xg'::"bit";
SELECT ' 1'::"bit";
SELECT '1 '::"bit";
SELECT ' x'::"bit";
SELECT '0 x'::"bit";
SELECT '1 x'::"bit";
SELECT '1010'::"bit";
SELECT '10101010 x'::"bit";
SELECT '11111111111111111111111111111111111111111111111111'::"bit";
SELECT '1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000 x'::"bit";
SELECT '1111'::"bit";
SELECT '11110000 x'::"bit";
SELECT '0                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::"bit";
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('0', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('1', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('10101010', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('11110000', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('2', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('x1F', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('X1f', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('b101', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('10 1', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('x', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('xg', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info(' 1', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('1 ', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info(' x', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('0 x', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('1 x', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('1010', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('10101010 x', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('11111111111111111111111111111111111111111111111111', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000 x', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('1111', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('11110000 x', 'pg_catalog."bit"');
SELECT * FROM pg_catalog.pg_input_error_info('0                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog."bit"');
--@ binary
SELECT NULL::"bit";
-- varbit
SELECT ''::varbit;
--@ binary
SELECT ''::varbit;
SELECT ''::varbit::text::varbit = ''::varbit;
SELECT pg_catalog.varbit_send(''::varbit);
SELECT ''::varbit(3);
SELECT '0'::varbit;
--@ binary
SELECT '0'::varbit;
SELECT '0'::varbit::text::varbit = '0'::varbit;
SELECT pg_catalog.varbit_send('0'::varbit);
SELECT '0'::varbit(3);
SELECT '1'::varbit;
--@ binary
SELECT '1'::varbit;
SELECT '1'::varbit::text::varbit = '1'::varbit;
SELECT pg_catalog.varbit_send('1'::varbit);
SELECT '1'::varbit(3);
SELECT '10101010'::varbit;
--@ binary
SELECT '10101010'::varbit;
SELECT '10101010'::varbit::text::varbit = '10101010'::varbit;
SELECT pg_catalog.varbit_send('10101010'::varbit);
SELECT '10101010'::varbit(3);
SELECT '1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000'::varbit;
--@ binary
SELECT '1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000'::varbit;
SELECT '1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000'::varbit::text::varbit = '1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000'::varbit;
SELECT pg_catalog.varbit_send('1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000'::varbit);
SELECT '1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000'::varbit(3);
SELECT '11110000'::varbit;
--@ binary
SELECT '11110000'::varbit;
SELECT '11110000'::varbit::text::varbit = '11110000'::varbit;
SELECT pg_catalog.varbit_send('11110000'::varbit);
SELECT '11110000'::varbit(3);
SELECT '2'::varbit;
SELECT 'x1F'::varbit;
SELECT 'X1f'::varbit;
SELECT 'b101'::varbit;
SELECT '10 1'::varbit;
SELECT 'x'::varbit;
SELECT 'xg'::varbit;
SELECT ' 1'::varbit;
SELECT '1 '::varbit;
SELECT ' x'::varbit;
SELECT '0 x'::varbit;
SELECT '1 x'::varbit;
SELECT '1010'::varbit;
SELECT '10101010 x'::varbit;
SELECT '11111111111111111111111111111111111111111111111111'::varbit;
SELECT '1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000 x'::varbit;
SELECT '1111'::varbit;
SELECT '11110000 x'::varbit;
SELECT '0                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::varbit;
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('0', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('1', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('10101010', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('11110000', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('2', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('x1F', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('X1f', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('b101', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('10 1', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('x', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('xg', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info(' 1', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('1 ', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info(' x', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('0 x', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('1 x', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('1010', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('10101010 x', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('11111111111111111111111111111111111111111111111111', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('1111111111111111111111111111111111111111111111111111111111111111000000000000000000000000000000000000 x', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('1111', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('11110000 x', 'pg_catalog.varbit');
SELECT * FROM pg_catalog.pg_input_error_info('0                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.varbit');
--@ binary
SELECT NULL::varbit;
