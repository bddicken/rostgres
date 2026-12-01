-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Type input and output by category, interval (1 of 1): 175 statements.
-- From interval to interval.
--@ errors unchecked

-- interval
SELECT '00:00:00'::"interval";
--@ binary
SELECT '00:00:00'::"interval";
SELECT '00:00:00'::"interval"::text::"interval" = '00:00:00'::"interval";
SELECT pg_catalog.interval_send('00:00:00'::"interval");
SELECT '00:00:00'::"interval"(2);
SELECT '1 day'::"interval";
--@ binary
SELECT '1 day'::"interval";
SELECT '1 day'::"interval"::text::"interval" = '1 day'::"interval";
SELECT pg_catalog.interval_send('1 day'::"interval");
SELECT '1 day'::"interval"(2);
SELECT '1 year 2 mons -3 days 04:05:06.789'::"interval";
--@ binary
SELECT '1 year 2 mons -3 days 04:05:06.789'::"interval";
SELECT '1 year 2 mons -3 days 04:05:06.789'::"interval"::text::"interval" = '1 year 2 mons -3 days 04:05:06.789'::"interval";
SELECT pg_catalog.interval_send('1 year 2 mons -3 days 04:05:06.789'::"interval");
SELECT '1 year 2 mons -3 days 04:05:06.789'::"interval"(2);
SELECT '-1 day +02:00:00'::"interval";
--@ binary
SELECT '-1 day +02:00:00'::"interval";
SELECT '-1 day +02:00:00'::"interval"::text::"interval" = '-1 day +02:00:00'::"interval";
SELECT pg_catalog.interval_send('-1 day +02:00:00'::"interval");
SELECT '-1 day +02:00:00'::"interval"(2);
SELECT '178000000 years'::"interval";
--@ binary
SELECT '178000000 years'::"interval";
SELECT '178000000 years'::"interval"::text::"interval" = '178000000 years'::"interval";
SELECT pg_catalog.interval_send('178000000 years'::"interval");
SELECT '178000000 years'::"interval"(2);
SELECT '-178000000 years'::"interval";
--@ binary
SELECT '-178000000 years'::"interval";
SELECT '-178000000 years'::"interval"::text::"interval" = '-178000000 years'::"interval";
SELECT pg_catalog.interval_send('-178000000 years'::"interval");
SELECT '-178000000 years'::"interval"(2);
SELECT 'infinity'::"interval";
--@ binary
SELECT 'infinity'::"interval";
SELECT 'infinity'::"interval"::text::"interval" = 'infinity'::"interval";
SELECT pg_catalog.interval_send('infinity'::"interval");
SELECT 'infinity'::"interval"(2);
SELECT '-infinity'::"interval";
--@ binary
SELECT '-infinity'::"interval";
SELECT '-infinity'::"interval"::text::"interval" = '-infinity'::"interval";
SELECT pg_catalog.interval_send('-infinity'::"interval");
SELECT '-infinity'::"interval"(2);
SELECT '@ 1 minute ago'::"interval";
--@ binary
SELECT '@ 1 minute ago'::"interval";
SELECT '@ 1 minute ago'::"interval"::text::"interval" = '@ 1 minute ago'::"interval";
SELECT pg_catalog.interval_send('@ 1 minute ago'::"interval");
SELECT '@ 1 minute ago'::"interval"(2);
SELECT 'P1Y2M3DT4H5M6S'::"interval";
--@ binary
SELECT 'P1Y2M3DT4H5M6S'::"interval";
SELECT 'P1Y2M3DT4H5M6S'::"interval"::text::"interval" = 'P1Y2M3DT4H5M6S'::"interval";
SELECT pg_catalog.interval_send('P1Y2M3DT4H5M6S'::"interval");
SELECT 'P1Y2M3DT4H5M6S'::"interval"(2);
SELECT '2147483647 days'::"interval";
--@ binary
SELECT '2147483647 days'::"interval";
SELECT '2147483647 days'::"interval"::text::"interval" = '2147483647 days'::"interval";
SELECT pg_catalog.interval_send('2147483647 days'::"interval");
SELECT '2147483647 days'::"interval"(2);
SELECT '0.5 months'::"interval";
--@ binary
SELECT '0.5 months'::"interval";
SELECT '0.5 months'::"interval"::text::"interval" = '0.5 months'::"interval";
SELECT pg_catalog.interval_send('0.5 months'::"interval");
SELECT '0.5 months'::"interval"(2);
SELECT '1.5 years'::"interval";
--@ binary
SELECT '1.5 years'::"interval";
SELECT '1.5 years'::"interval"::text::"interval" = '1.5 years'::"interval";
SELECT pg_catalog.interval_send('1.5 years'::"interval");
SELECT '1.5 years'::"interval"(2);
SELECT ''::"interval";
SELECT ' '::"interval";
SELECT 'garbage'::"interval";
SELECT E'\x01'::"interval";
SELECT '2147483648 days'::"interval";
SELECT '178956971 years'::"interval";
SELECT '-2147483649 months'::"interval";
SELECT '-2147483648 months'::"interval";
SELECT '1 fortnight'::"interval";
SELECT 'P'::"interval";
SELECT 'PT'::"interval";
SELECT '1 day 2'::"interval";
SELECT '@'::"interval";
SELECT '1:2:3:4'::"interval";
SELECT '12 days 7'::"interval";
SELECT 'P1Y2M3DT4H5M6.789S'::"interval";
SELECT '1 2 3'::"interval";
SELECT 'P0001-02-03T04:05:06'::"interval";
SELECT '9223372036854775807 microseconds'::"interval";
SELECT '2562047788:00:54.775808'::"interval";
SELECT '1 week ago ago'::"interval";
SELECT '00:0'::"interval";
SELECT '00:00:00 x'::"interval";
SELECT '1 '::"interval";
SELECT '1 day x'::"interval";
SELECT '1 year 2 mons -3 '::"interval";
SELECT '1 year 2 mons -3 days 04:05:06.789 x'::"interval";
SELECT '-1 day +'::"interval";
SELECT '-1 day +02:00:00 x'::"interval";
SELECT '1780000'::"interval";
SELECT '178000000 years x'::"interval";
SELECT '-1780000'::"interval";
SELECT '-178000000 years x'::"interval";
SELECT 'infi'::"interval";
SELECT 'infinity x'::"interval";
SELECT '-inf'::"interval";
SELECT '-infinity x'::"interval";
SELECT '@ 1 min'::"interval";
SELECT '@ 1 minute ago x'::"interval";
SELECT 'P1Y2M3D'::"interval";
SELECT 'P1Y2M3DT4H5M6S x'::"interval";
SELECT '2147483'::"interval";
SELECT '2147483647 days x'::"interval";
SELECT '0.5 m'::"interval";
SELECT '0.5 months x'::"interval";
SELECT '1.5 '::"interval";
SELECT '1.5 years x'::"interval";
SELECT '1 day                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::"interval";
SELECT * FROM pg_catalog.pg_input_error_info('00:00:00', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('1 day', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('1 year 2 mons -3 days 04:05:06.789', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('-1 day +02:00:00', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('178000000 years', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('-178000000 years', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('infinity', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('-infinity', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('@ 1 minute ago', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('P1Y2M3DT4H5M6S', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('2147483647 days', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('0.5 months', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('1.5 years', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('2147483648 days', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('178956971 years', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('-2147483649 months', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('-2147483648 months', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('1 fortnight', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('P', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('PT', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('1 day 2', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('@', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('1:2:3:4', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('12 days 7', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('P1Y2M3DT4H5M6.789S', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('1 2 3', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('P0001-02-03T04:05:06', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('9223372036854775807 microseconds', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('2562047788:00:54.775808', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('1 week ago ago', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('00:0', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('00:00:00 x', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('1 ', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('1 day x', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('1 year 2 mons -3 ', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('1 year 2 mons -3 days 04:05:06.789 x', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('-1 day +', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('-1 day +02:00:00 x', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('1780000', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('178000000 years x', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('-1780000', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('-178000000 years x', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('infi', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('infinity x', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('-inf', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('-infinity x', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('@ 1 min', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('@ 1 minute ago x', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('P1Y2M3D', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('P1Y2M3DT4H5M6S x', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('2147483', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('2147483647 days x', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('0.5 m', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('0.5 months x', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('1.5 ', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('1.5 years x', 'pg_catalog."interval"');
SELECT * FROM pg_catalog.pg_input_error_info('1 day                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog."interval"');
--@ binary
SELECT NULL::"interval";
