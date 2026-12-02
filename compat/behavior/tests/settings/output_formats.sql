-- Everything that changes how values are read and written.  One table of
-- awkward values (dates and timestamps at DST changes, leap days, year ends,
-- BC and far-future years, infinities; intervals of every shape; numerics,
-- floats, money, bytea, booleans, arrays and a composite of them) is read
-- again after each change of setting, and input literals that mean something
-- else under the new setting are fed in beside it.  Then the mechanics of
-- settings themselves: SET LOCAL, savepoints, RESET, function SET clauses,
-- set_config, custom parameters, role and database defaults, pg_settings,
-- and the errors for bad values and wrong contexts.
--
-- Of the data type code, cash.c (money under lc_monetary), encode.c and
-- bytea.c (bytea_output), numutils.c, bool.c, int.c, arrayutils.c,
-- rowtypes.c and pg_locale_libc.c (lc_* settings) are ported; formatting.c,
-- datetime.c, date.c, timestamp.c and float.c are not yet.

CREATE TYPE moment AS (at timestamptz, span interval, amt money, raw bytea, f float8, yes bool);

CREATE TABLE awk (
    id   int PRIMARY KEY,
    d    date,
    ts   timestamp,
    tz   timestamptz,
    t    time,
    ttz  timetz,
    iv   interval,
    n    numeric,
    f8   float8,
    f4   float4,
    m    money,
    b    bytea,
    ok   bool,
    ats  timestamptz[],
    ivs  interval[],
    fs   float8[],
    snap moment
);

INSERT INTO awk VALUES
 (1, '2024-02-29', '2024-02-29 23:59:59.999999', '2024-03-10 06:59:59.5+00',
     '00:00:00', '23:59:59.999999+14', '1 year 2 mons 3 days 04:05:06.789',
     0.000001, 1e-320, 1.17549435e-38, 1234567.89, '\x00ff', true,
     '{"2024-03-10 06:59:59+00","2024-03-10 07:00:00+00"}',
     '{"1 day","24 hours","-1 mon +30 days"}', '{1e-320,NaN,-Infinity}',
     ROW('2024-03-31 00:59:59+00', '-2 days 03:00', 12.34, '\xdeadbeef', 0.1, true)),
 (2, '4714-11-24 BC', '0044-03-15 12:00:00 BC', '1883-11-18 16:59:59+00',
     '24:00:00', '00:00:00-15:59', '-1 years -2 mons +3 days -04:05:06',
     -99999999999999999999.99999, 'NaN', '-Infinity', -0.01, '\x', false,
     '{"0001-01-01 00:00:00+00 BC","1883-11-18 17:00:00+00"}',
     '{"-1 years -2 mons","@ 3 days ago"}', '{-0,4.9e-324}',
     ROW('0044-03-15 12:00:00+00 BC', '1 mon -1 days', -0.01, '\x', 'NaN', false)),
 (3, 'infinity', '-infinity', 'infinity', '23:59:59.999999', '12:34:56.789+05:45',
     'infinity', 'NaN', 'Infinity', 'NaN', 0, '\x5c27225c', NULL,
     '{infinity,-infinity,NULL}', '{infinity,-infinity}', '{Infinity,-0}', NULL),
 (4, '2023-12-31', '2023-12-31 23:59:60', '2024-11-03 05:30:00+00',
     '12:00', '12:00-03:30', '1 mon -1 days', 123456789012345678901234567890.123456789,
     0.1, 0.1, 92233720368547758.07, '\x00', NULL,
     '{"2024-11-03 05:30:00+00","2024-11-03 06:30:00+00"}',
     '{"1 day 1 hour","25 hours"}', '{0.1,0.30000000000000004}',
     ROW('2024-11-03 06:00:00+00', '25:00:00', 92233720368547758.07, '\x00', 1e300, NULL)),
 (5, '294276-12-31', '294276-12-31 23:59:59.999999', '2024-03-31 01:00:00+00',
     '13:14:15.5', '13:14:15.5+00', '178000000 years', 1.5,
     2.2250738585072014e-308, 3.4028235e38, -92233720368547758.08, '\xc3a9e282ac', true,
     '{"2024-03-31 00:59:59+00","2024-03-31 01:00:00+00"}', '{"-178000000 years"}',
     '{2.2250738585072014e-308,1.7976931348623157e308}',
     ROW('294276-12-31 23:59:59.999999+00', '0.000001 seconds', -92233720368547758.08, '\xc3a9', 'Infinity', true)),
 (6, '5874897-12-31', '1999-12-31 23:59:59.5', '2024-10-05 15:30:00+00',
     '00:00:00.000001', '00:00:00.000001-00:00:01', '-00:00:00.000001', 0,
     -0.0, '-0', 0, '\x0a0d09', false,
     '{"2024-10-05 15:29:59+00","2024-10-05 15:30:00+00"}', '{"-0.000001 seconds"}',
     '{-0,0}', ROW(NULL, NULL, NULL, NULL, NULL, NULL)),
 (7, '1986-01-01', '1985-12-31 18:30:00', '1985-12-31 18:30:00+00',
     '18:30', '18:30+05:30', '-1 days +23:59:59.999999', -0.000000000000000000001,
     4.9e-324, 1.4e-45, 0.01, '\x7f80', true,
     '{"1985-12-31 18:29:59+00","1985-12-31 18:30:00+00"}', '{"1.5 years 0.5 months","1.5 days"}',
     '{4.9e-324,1e23}', ROW('1985-12-31 18:30:00+00', '-1 days +23:59:59.999999', 0.01, '\x7f', 1e23, false)),
 (8, '1900-01-01', '1900-01-01 00:00:00', '1800-01-01 00:00:00+00',
     '06:07:08', '06:07:08+15:59', '1 day -00:00:00.000001', -1.50000,
     0.30000000000000004, 16777217, 1.005, '\x01020304050607', false,
     '{"1800-01-01 00:00:00+00","1847-12-01 00:01:15+00"}', '{"1 day -00:00:00.000001"}',
     '{0.30000000000000004,123456789012345680}', ROW('1800-01-01 00:00:00+00', '6 years 5 mons 4 days', 1.005, '\x', -1e-300, true)),
 (9, '2000-02-29', '2000-02-29 12:00:00', '2024-04-06 15:00:00+00',
     '11:59:59.999999', '11:59:59.999999-12', '-178000000 years', 9.99e130,
     1.7976931348623157e308, -3.4028235e38, 42, '\xffffffff', true,
     '{"2024-04-06 14:30:00+00","2024-04-06 15:00:00+00","2024-04-06 15:30:00+00"}',
     '{"P1Y2M3DT4H5M6.5S","P-1D"}', '{1.7976931348623157e308,-1.7976931348623157e308}',
     ROW('2024-04-06 15:00:00+00', 'P0001-02-03T04:05:06', 42, '\xff', 0.30000000000000004, true)),
 (10, '2038-01-19', '2038-01-19 03:14:08', '2038-01-19 03:14:08+00',
     '03:14:08', '03:14:08+01', '1.5 years 0.5 months 1.5 days 1.5 hours',
     0.1234567890123456789012345678901234567890, 123456789.123456789, 123456789.123456789,
     -1234.56, '\x6869', false,
     '{"2038-01-19 03:14:08+00"}', '{"6 years 5 mons 4 days 03:02:01"}',
     '{123456789.123456789,0.1e-5}', ROW('2038-01-19 03:14:08+00', '@ 1 hour ago', -1234.56, '\x68', 1e-5, false));

SELECT * FROM awk ORDER BY id;
SELECT id, (snap).at, (snap).span, (snap).amt, (snap).raw, (snap).f, (snap).yes FROM awk ORDER BY id;
SELECT id, ats[1], ivs[1], fs[2], snap IS NULL AS all_null, snap IS NOT NULL AS all_set FROM awk ORDER BY id;

-- The reported parameters as the session starts.
SHOW TimeZone;
SHOW DateStyle;
SHOW IntervalStyle;
SHOW client_encoding;
SHOW standard_conforming_strings;

-- TimeZone: named zones with daylight time.
SET TimeZone = 'America/New_York';
SELECT id, d, ts, tz, ttz, ats FROM awk ORDER BY id;
SELECT id, snap FROM awk ORDER BY id;
SELECT '2024-03-10 02:30:00'::timestamptz AS nonexistent,
       '2024-03-10 01:59:59'::timestamptz AS before_gap,
       '2024-03-10 03:00:00'::timestamptz AS after_gap,
       '2024-11-03 01:30:00'::timestamptz AS ambiguous,
       '2024-11-03 01:30:00 EDT'::timestamptz AS ambiguous_edt,
       '2024-11-03 01:30:00 EST'::timestamptz AS ambiguous_est;
SELECT tz + interval '1 day' AS plus_day, tz + interval '24 hours' AS plus_24h,
       tz - interval '1 day' AS minus_day, tz + interval '1 mon' AS plus_mon
FROM (VALUES ('2024-03-09 12:00:00'::timestamptz), ('2024-11-02 12:00:00'),
             ('2024-03-10 01:30:00'), ('2024-11-03 01:30:00'), ('2024-01-31 00:00:00')) v(tz)
ORDER BY tz;
SELECT '2024-03-11 00:00'::timestamptz - '2024-03-10 00:00'::timestamptz AS spring_day,
       '2024-11-04 00:00'::timestamptz - '2024-11-03 00:00'::timestamptz AS fall_day,
       age('2024-11-04 00:00'::timestamptz, '2024-03-10 00:00'::timestamptz) AS age_tz,
       age('2024-03-10 00:00'::timestamp, '2023-02-28 12:00'::timestamp) AS age_ts,
       age('2024-02-29'::date::timestamp, '2023-03-31'::timestamp) AS age_leap;
SELECT id, date_trunc('day', tz) AS day, date_trunc('hour', tz) AS hour,
       date_trunc('month', tz) AS month, date_trunc('day', tz, 'Europe/London') AS london_day,
       date_trunc('week', tz) AS week
FROM awk WHERE id IN (1, 4, 5, 6, 7, 9, 10) ORDER BY id;
SELECT id, extract(epoch FROM tz) AS epoch, extract(timezone FROM tz) AS tz_secs,
       extract(timezone_hour FROM tz) AS tzh, extract(timezone_minute FROM tz) AS tzm,
       extract(hour FROM tz) AS hour, extract(isodow FROM tz) AS isodow,
       extract(doy FROM tz) AS doy, extract(julian FROM tz) AS julian
FROM awk WHERE id <> 3 ORDER BY id;
SELECT id, date_part('microseconds', ts) AS us, extract(millennium FROM d) AS mil,
       extract(century FROM d) AS cent, extract(decade FROM d) AS dec, extract(isoyear FROM d) AS isoyear,
       extract(week FROM d) AS week
FROM awk WHERE id NOT IN (3) ORDER BY id;
SELECT date_bin('1 hour', '2024-11-03 01:45:00-04'::timestamptz, '2000-01-01 00:00:00+00') AS bin_edt,
       date_bin('1 hour', '2024-11-03 01:45:00-05'::timestamptz, '2000-01-01 00:00:00+00') AS bin_est,
       date_bin('15 minutes', '2024-03-10 03:07:00'::timestamptz, '2024-03-10 00:00:00') AS bin_gap,
       date_bin('1 day', '2024-03-10 12:00'::timestamp, '2024-01-01'::timestamp) AS bin_ts;
SELECT make_timestamptz(2024, 3, 10, 2, 30, 0) AS gap,
       make_timestamptz(2024, 11, 3, 1, 30, 0) AS overlap,
       make_timestamptz(2024, 3, 10, 2, 30, 0, 'Asia/Kolkata') AS kolkata,
       make_timestamptz(-44, 3, 15, 12, 0, 0, 'UTC') AS ides,
       make_timestamp(2024, 2, 29, 23, 59, 59.999999) AS ts,
       make_date(-4714, 11, 24) AS first_day,
       make_interval(years => 1, months => -14, days => 3, hours => -4, mins => 5, secs => 6.5) AS iv;
SELECT justify_days(interval '-35 days 25 hours') AS jd, justify_hours(interval '1 mon -49 hours') AS jh,
       justify_interval(interval '1 mon -1 days -1 hours') AS ji, justify_interval(interval '-1 mon 31 days') AS ji2;
SELECT g FROM generate_series('2024-03-09 18:00'::timestamptz, '2024-03-10 12:00', '6 hours') g ORDER BY g;
SELECT g FROM generate_series('2024-11-02 00:00'::timestamptz, '2024-11-05 00:00', '1 day') g ORDER BY g;
SELECT g FROM generate_series('2024-11-02 00:00+00'::timestamptz, '2024-11-05 00:00+00', '1 day', 'Europe/London') g ORDER BY g;
SELECT g FROM generate_series('2024-02-28'::timestamp, '2024-03-02', '1 day') g ORDER BY g;

-- AT TIME ZONE in both directions, and AT LOCAL.
SELECT id, tz AT TIME ZONE 'Asia/Kathmandu' AS ktm, tz AT TIME ZONE 'Australia/Lord_Howe' AS lhi,
       tz AT TIME ZONE 'UTC' AS utc, tz AT TIME ZONE INTERVAL '-03:30' AS minus_330,
       tz AT TIME ZONE '+05' AS posix_plus5, tz AT LOCAL AS here
FROM awk WHERE id IN (1, 2, 4, 6, 7, 8, 9) ORDER BY id;
SELECT id, ts AT TIME ZONE 'Europe/London' AS from_london, ts AT TIME ZONE 'Asia/Kolkata' AS from_kolkata,
       ts AT LOCAL AS from_here
FROM awk WHERE id IN (1, 6, 7, 8, 9, 10) ORDER BY id;
SELECT '2024-03-31 01:30:00'::timestamp AT TIME ZONE 'Europe/London' AS london_gap,
       '2024-10-27 01:30:00'::timestamp AT TIME ZONE 'Europe/London' AS london_overlap,
       '2024-10-06 02:15:00'::timestamp AT TIME ZONE 'Australia/Lord_Howe' AS lhi_gap,
       '2024-04-07 01:45:00'::timestamp AT TIME ZONE 'Australia/Lord_Howe' AS lhi_overlap,
       '1986-01-01 00:10:00'::timestamp AT TIME ZONE 'Asia/Kathmandu' AS ktm_gap;
SELECT timezone('Asia/Kolkata', '2024-01-01 00:00:00+00'::timestamptz) AS f1,
       timezone('Asia/Kolkata', '2024-01-01 00:00:00'::timestamp) AS f2,
       '12:00:00-05'::timetz AT TIME ZONE 'Asia/Kathmandu' AS timetz_shift;
--@ error 22023
SELECT '2024-01-01 00:00'::timestamptz AT TIME ZONE 'Mars/Olympus_Mons';

SET TimeZone = 'Europe/London';
SELECT id, tz, ats, ttz FROM awk ORDER BY id;
SELECT '2024-03-31 01:30'::timestamptz AS gap, '2024-10-27 01:30'::timestamptz AS overlap,
       '1847-12-01 00:00'::timestamptz AS lmt_end, '1971-06-01 12:00'::timestamptz AS bst_all_year,
       '2024-10-27 01:30 BST'::timestamptz AS bst, '2024-10-27 01:30 GMT'::timestamptz AS gmt;
SELECT g FROM generate_series('2024-03-30 12:00'::timestamptz, '2024-04-01 00:00', '12 hours') g ORDER BY g;

SET TimeZone = 'Australia/Lord_Howe';
SELECT id, tz, ats, snap FROM awk WHERE id IN (1, 4, 6, 9) ORDER BY id;
SELECT '2024-10-06 02:15'::timestamptz AS gap, '2024-04-07 01:45'::timestamptz AS overlap,
       '2024-10-06 01:00'::timestamptz + interval '1 day' AS plus_day,
       '2024-10-06 01:00'::timestamptz + interval '24 hours' AS plus_24h,
       extract(timezone FROM '2024-10-07'::timestamptz) AS summer_offset,
       extract(timezone FROM '2024-07-01'::timestamptz) AS winter_offset;
SELECT date_trunc('day', '2024-10-06 12:00'::timestamptz) AS d1, date_trunc('hour', '2024-10-06 02:45'::timestamptz) AS h1,
       to_char('2024-10-06 03:00'::timestamptz, 'YYYY-MM-DD HH24:MI:SS TZ OF TZH:TZM') AS formatted;

SET TimeZone = 'Asia/Kolkata';
SELECT id, tz, ttz, ats FROM awk WHERE id IN (1, 4, 7, 8) ORDER BY id;
SET TimeZone = 'Asia/Kathmandu';
SELECT id, tz, ats FROM awk WHERE id IN (1, 7, 8) ORDER BY id;
SELECT '1985-12-31 23:59'::timestamptz AS before_change, '1986-01-01 00:10'::timestamptz AS in_gap,
       '1986-01-01 00:15'::timestamptz AS after_change,
       to_char('2024-06-01 12:00+00'::timestamptz, 'HH24:MI TZ OF TZH TZM') AS fmt;

-- POSIX zone strings and fixed offsets.  A POSIX offset counts west of
-- Greenwich, an ISO offset east of it.
SET TimeZone = 'EST5EDT';
SELECT id, tz FROM awk WHERE id IN (1, 4, 10) ORDER BY id;
SET TimeZone = 'UTC+3';
SELECT tz, '2024-06-01 12:00'::timestamptz AS lit, '2024-06-01 12:00+3'::timestamptz AS iso FROM awk WHERE id = 1;
SET TimeZone = '<+0545>-5:45';
SELECT tz, to_char(tz, 'TZ OF') AS fmt FROM awk WHERE id = 1;
SET TimeZone = 'XST3XDT,M3.2.0,M11.1.0';
SELECT id, tz, to_char(tz, 'TZ') AS abbrev FROM awk WHERE id IN (1, 4, 5, 9) ORDER BY id;
SET TIME ZONE INTERVAL '+05:30' HOUR TO MINUTE;
SHOW TimeZone;
SELECT id, tz FROM awk WHERE id IN (1, 8) ORDER BY id;
SET TIME ZONE -7;
SHOW TimeZone;
SELECT id, tz, ttz FROM awk WHERE id IN (1, 2) ORDER BY id;
SET TIME ZONE 2.5;
SHOW TimeZone;
--@ error 22023
SET TimeZone = 'Mars/Olympus_Mons';
--@ error 22023
SET TIME ZONE INTERVAL '1 day';
SHOW TimeZone;

-- Time zone abbreviations, and the abbreviation sets.
SET TimeZone = 'UTC';
SELECT '2024-01-15 12:00 EST'::timestamptz AS est, '2024-01-15 12:00 IST'::timestamptz AS ist,
       '2024-01-15 12:00 CST'::timestamptz AS cst, '2024-01-15 12:00 LHDT'::timestamptz AS lhdt;
SELECT abbrev, utc_offset, is_dst FROM pg_timezone_abbrevs WHERE abbrev IN ('EST', 'IST', 'CST', 'ACDT', 'NPT') ORDER BY abbrev;
SET timezone_abbreviations = 'Australia';
SHOW timezone_abbreviations;
SELECT '2024-01-15 12:00 EST'::timestamptz AS est, '2024-01-15 12:00 CST'::timestamptz AS cst,
       '2024-01-15 12:00 ACDT'::timestamptz AS acdt;
SET timezone_abbreviations = 'India';
SELECT '2024-01-15 12:00 IST'::timestamptz AS ist;
RESET timezone_abbreviations;
SELECT '2024-01-15 12:00 IST'::timestamptz AS ist;
SET TimeZone = 'America/New_York';
--@ error 22007
SELECT '2024-01-15 12:00 XYZT'::timestamptz;

-- DateStyle: output and the reading of ambiguous input.
SET DateStyle = 'SQL, DMY';
SELECT id, d, ts, tz FROM awk ORDER BY id;
SELECT '01/02/03'::date AS a, '1/2/2003'::date AS b, '2003-02-01'::date AS iso, '01-feb-03'::date AS c;
SET DateStyle = 'SQL, MDY';
SELECT id, d, ts, tz FROM awk WHERE id IN (1, 2, 5, 7) ORDER BY id;
SELECT '01/02/03'::date AS a, '12/31/03'::date AS dec31;
--@ error 22008
SELECT '13/02/03'::date;
SET DateStyle = 'Postgres, MDY';
SELECT id, d, ts, tz, snap FROM awk ORDER BY id;
SELECT '01/02/03'::date AS a, 'Wed Mar 10 02:30:00 2024'::timestamptz AS pg_in;
SET DateStyle = 'Postgres, DMY';
SELECT id, d, ts, tz FROM awk WHERE id IN (1, 2, 8) ORDER BY id;
SET DateStyle = 'German';
SHOW DateStyle;
SELECT id, d, ts, tz FROM awk ORDER BY id;
SELECT '01.02.03'::date AS a, '01/02/03'::date AS b;
SET DateStyle = 'ISO, YMD';
SELECT '01/02/03'::date AS a, '03/02/01'::date AS b;
SET DateStyle = 'YMD';
SHOW DateStyle;
SET DateStyle = 'SQL';
SHOW DateStyle;
--@ error 22008
SELECT '31/12/2024'::date;
--@ error 22023
SET DateStyle = 'ISO, Klingon';
--@ error 22023
SET DateStyle = 'ISO, German, SQL';
SET DateStyle = 'ISO, MDY';

-- IntervalStyle, output and input in each syntax.
SET IntervalStyle = 'postgres_verbose';
SELECT id, iv, ivs FROM awk ORDER BY id;
SELECT '@ 1 year 2 mons -3 days ago'::interval AS verbose_ago, '1 2:03:04'::interval AS bare;
SET IntervalStyle = 'sql_standard';
SELECT id, iv, ivs FROM awk ORDER BY id;
SELECT '-1 2:03:04'::interval AS neg_all, '1-2'::interval AS ym, '-1-2 +3 -4:05:06'::interval AS mixed,
       'P1Y2M3DT4H5M6.5S'::interval AS iso_in, '1 year -2 mons'::interval AS pg_in;
SET IntervalStyle = 'iso_8601';
SELECT id, iv, ivs FROM awk ORDER BY id;
SELECT 'P0001-02-03T04:05:06'::interval AS alt_form, 'PT-1H30M'::interval AS neg_hour, 'P1.5Y'::interval AS frac_year,
       '-1 2:03:04'::interval AS neg_bare, make_interval(secs => -0.5) AS half_back;
SET IntervalStyle = 'postgres';
SELECT '-1 2:03:04'::interval AS neg_bare, 'P-1Y-2M3D'::interval AS iso_neg;
--@ error 22023
SET IntervalStyle = 'iso';
--@ error 22007
SELECT 'P1Y2X'::interval;
--@ error 22008
SELECT '178956971 years'::interval;

-- bytea_output.
SET bytea_output = 'escape';
SELECT id, b, (snap).raw FROM awk ORDER BY id;
SELECT '\x00e9'::bytea AS hex_in, 'a\\b\000c'::bytea AS escape_in, encode('\x5c00ff'::bytea, 'escape') AS enc;
SET bytea_output = 'hex';
SELECT id, b FROM awk ORDER BY id;
--@ error 22023
SET bytea_output = 'base64';

-- extra_float_digits from -15 to 3.
SET extra_float_digits = -15;
SELECT id, f8, f4, fs FROM awk ORDER BY id;
SELECT pi() AS pi, 0.1::float8 + 0.2 AS sum, (1::float4 / 3) AS third, 1e23::float8 AS e23;
SET extra_float_digits = -10;
SELECT id, f8, f4 FROM awk ORDER BY id;
SELECT pi() AS pi, 0.1::float8 + 0.2 AS sum, (1::float4 / 3) AS third, 1e23::float8 AS e23;
SET extra_float_digits = -1;
SELECT id, f8, f4, fs FROM awk ORDER BY id;
SELECT pi() AS pi, 0.1::float8 + 0.2 AS sum, (1::float4 / 3) AS third, 1e23::float8 AS e23;
SET extra_float_digits = 0;
SELECT id, f8, f4, fs, snap FROM awk ORDER BY id;
SELECT pi() AS pi, 0.1::float8 + 0.2 AS sum, (1::float4 / 3) AS third, 1e23::float8 AS e23;
SET extra_float_digits = 2;
SELECT id, f8, f4 FROM awk ORDER BY id;
SET extra_float_digits = 3;
SELECT id, f8, f4, fs FROM awk ORDER BY id;
SELECT pi() AS pi, 0.1::float8 + 0.2 AS sum, (1::float4 / 3) AS third, 1e23::float8 AS e23;
--@ error 22023
SET extra_float_digits = 4;
--@ error 22023
SET extra_float_digits = -16;
RESET extra_float_digits;
--@ error 22003
SELECT '1e-400'::float8;

-- lc_monetary, lc_numeric and lc_time.
SET lc_monetary = 'en_US.UTF-8';
SELECT id, m, (snap).amt FROM awk ORDER BY id;
SELECT '$1,234.56'::money AS dollars, '(12.34)'::money AS parens, '-$0.99'::money AS neg,
       to_char(1234.5, 'L9G999D99') AS l_fmt;
SET lc_monetary = 'de_DE.UTF-8';
SELECT id, m FROM awk ORDER BY id;
SELECT '1.234,56'::money AS de_in, '-7,5'::money AS de_neg, 12.345::money AS rounded, to_char(1234.5, 'L9G999D99') AS l_fmt;
SET lc_monetary = 'fr_FR.UTF-8';
SELECT id, m FROM awk WHERE id IN (1, 2, 4, 5, 10) ORDER BY id;
SET lc_monetary = 'en_GB.UTF-8';
SELECT id, m FROM awk WHERE id IN (1, 2, 10) ORDER BY id;
SET lc_monetary = 'ja_JP.UTF-8';
SELECT id, m FROM awk WHERE id IN (1, 2, 4, 5, 10) ORDER BY id;
SELECT '1234'::money AS yen_in, '1234.56'::money * 2 AS doubled;
SET lc_monetary = 'C';
SELECT id, m FROM awk WHERE id IN (1, 2, 10) ORDER BY id;
--@ error 22023
SET lc_monetary = 'xx_XX.UTF-8';
--@ error 22P02
SELECT '12,34,5x'::money;
--@ error 22003
SELECT '92233720368547758.08'::money;

SET lc_numeric = 'de_DE.UTF-8';
SELECT n, f8, to_char(n, '9G999G999D999') AS fmt, to_char(1234567.891, '9G999G999D999') AS fmt2,
       to_char(-0.5, 'FM9990D00') AS fm, to_number('1.234,5', '9G999D9') AS parsed
FROM awk WHERE id = 1;
SET lc_numeric = 'fr_FR.UTF-8';
SELECT to_char(1234567.891, '9G999G999D999') AS fmt, to_char(1234567.891, '9,999,999.999') AS literal_sep;
RESET lc_numeric;
SELECT to_char(1234567.891, '9G999G999D999') AS fmt;

SET lc_time = 'de_DE.UTF-8';
SELECT id, to_char(ts, 'TMDay, DD. TMMonth YYYY') AS long_form, to_char(ts, 'TMDy TMMon') AS short_form,
       to_char(ts, 'Day Month') AS untranslated
FROM awk WHERE id IN (1, 4, 7, 8, 9, 10) ORDER BY id;
SELECT to_date('29 Februar 2024', 'DD TMMonth YYYY') AS de_in;
SET lc_time = 'fr_FR.UTF-8';
SELECT id, to_char(ts, 'TMDay DD TMMonth YYYY') AS long_form, to_char(ts, 'TMdy TMmon') AS short_form
FROM awk WHERE id IN (1, 4, 8, 10) ORDER BY id;
SET lc_time = 'ja_JP.UTF-8';
SELECT id, to_char(ts, 'TMDay TMMonth TMMon') AS ja FROM awk WHERE id IN (1, 10) ORDER BY id;
RESET lc_time;
SELECT to_char(ts, 'TMDay TMMonth') AS c_locale FROM awk WHERE id = 1;
--@ error 22023
SET lc_time = 'de_XX';

-- to_char for timestamps: every pattern family.
SET TimeZone = 'America/New_York';
SELECT id, to_char(ts, 'YYYY Y,YYY YYY YY Y IYYY IYY IY I CC') AS years,
       to_char(ts, 'MM MON Mon mon MONTH Month month RM rm') AS months,
       to_char(ts, 'DDD DD D ID IDDD W WW IW J Q') AS days
FROM awk WHERE id NOT IN (3) ORDER BY id;
SELECT id, to_char(ts, 'HH HH12 HH24 MI SS MS US SSSS SSSSS') AS clock,
       to_char(ts, 'FF1 FF2 FF3 FF4 FF5 FF6') AS fractions,
       to_char(ts, 'AM am A.M. a.m. PM pm P.M. p.m.') AS meridian,
       to_char(ts, 'AD ad A.D. a.d. BC bc B.C. b.c.') AS era
FROM awk WHERE id NOT IN (3) ORDER BY id;
SELECT id, to_char(tz, 'YYYY-MM-DD HH24:MI:SS TZ tz OF TZH:TZM') AS zoned,
       to_char(ts, 'YYYY-MM-DD HH24:MI:SS TZ OF') AS unzoned
FROM awk ORDER BY id;
SELECT id, to_char(ts, 'FMDay FMMonth FMDD FMHH12 FMMI') AS fm,
       to_char(ts, 'DDth DDTH FMDDth Dth IDDDth Jth') AS ordinals,
       to_char(ts, 'DDSP') AS spelled,
       to_char(ts, '"Q"Q "week" IW "of" IYYY \"quoted\" HH24\\MI') AS literals,
       to_char(ts, 'FXYYYY-MM-DD') AS fx
FROM awk WHERE id IN (1, 2, 4, 6, 8, 10) ORDER BY id;
SELECT to_char(interval '1 year 2 mons 3 days 04:05:06.789', 'YYYY MM DD HH24 MI SS MS US') AS iv1,
       to_char(interval '-1 years -2 mons 3 days -04:05:06', 'FMYYYY FMMM FMDD FMHH24:MI:SS') AS iv2,
       to_char(interval '49 hours 30 minutes', 'HH HH12 HH24 DD SSSS') AS iv3,
       to_char(interval '178000000 years', 'Y,YYY CC') AS iv4,
       to_char(interval '-00:00:00.000001', 'HH24:MI:SS.US') AS iv5;
SELECT to_char(date '2024-02-29', 'YYYY-MM-DD Day IYYY-IW-ID') AS d1,
       to_char(date '2021-01-03', 'YYYY-MM-DD IYYY-IW-ID WW W') AS d2,
       to_char(time '13:14:15.5', 'HH12:MI:SS AM') AS t1,
       to_char('infinity'::timestamptz, 'YYYY') AS inf;

-- to_char for numbers: every pattern.
SELECT v, to_char(v, '99999.999') AS plain, to_char(v, '00000.000') AS zeros, to_char(v, 'FM99999.999') AS fm,
       to_char(v, '99,999.99') AS commas, to_char(v, '9G999D99') AS gd, to_char(v, 'S99999.9') AS lead_sign,
       to_char(v, '99999.9S') AS trail_sign, to_char(v, '99999PR') AS pr, to_char(v, '99999MI') AS mi,
       to_char(v, 'PL99999') AS pl, to_char(v, 'SG99999') AS sg, to_char(v, 'L99999.99') AS l
FROM (VALUES (0::numeric), (-0.5), (1234.5678), (-1234.5678), (99999.9995), (-100000), (0.0001)) x(v)
ORDER BY v;
SELECT v, to_char(v, 'RN') AS rn, to_char(v, 'FMRN') AS fmrn, to_char(v, 'rn') AS lower_rn,
       to_char(v, '9999th') AS th, to_char(v, 'FM9999TH') AS fm_th, to_char(v, '99V999') AS v_shift,
       to_char(v, '9.99EEEE') AS sci, to_char(v, '0.000EEEE') AS zero_sci
FROM (VALUES (1::numeric), (4), (11), (12), (13), (21), (3999), (4000), (-7)) x(v)
ORDER BY v;
SELECT to_char(1234567.891::float8, '9G999G999D999') AS f8, to_char(1e300::float8, '9.99EEEE') AS f8_sci,
       to_char('NaN'::float8, '999.99') AS f8_nan, to_char('Infinity'::float4, '9.9EEEE') AS f4_inf,
       to_char(-12345::int4, '999,999PR') AS i4, to_char(9223372036854775807::int8, '9999999999999999999') AS i8,
       to_char(12::int2, '0000') AS i2, to_char(0.000001::float8, '0.000000999') AS small,
       to_char('NaN'::numeric, '9.99EEEE') AS num_nan;
--@ error 42601
SELECT to_char(1.5, '9.9EEEE9');
--@ error 42601
SELECT to_char(1.5, 'FM9.9EEEE');
--@ error 42601
SELECT to_char(1.5, '9.9V9.9');

-- to_date, to_timestamp and to_number, with matching and mismatching templates.
SELECT to_date('2024-02-29', 'YYYY-MM-DD') AS leap, to_date('31 Dec 2024', 'DD Mon YYYY') AS mon_name,
       to_date('2024 060', 'YYYY DDD') AS doy, to_date('2024-W09-4', 'IYYY-"W"IW-ID') AS iso_week,
       to_date('2460370', 'J') AS julian, to_date('44 BC 03 15', 'YYYY BC MM DD') AS bc,
       to_date('20240229', 'YYYYMMDD') AS packed, to_date('24-2-9', 'YY-MM-DD') AS short_year;
SELECT to_timestamp('2024-03-10 02:30:00', 'YYYY-MM-DD HH24:MI:SS') AS gap,
       to_timestamp('2024-11-03 01:30:00 -05', 'YYYY-MM-DD HH24:MI:SS TZH') AS with_tzh,
       to_timestamp('2024-11-03 01:30 +05:45', 'YYYY-MM-DD HH24:MI TZH:TZM') AS with_tzm,
       to_timestamp('12:30:45.123456 PM 2024-01-01', 'HH12:MI:SS.US AM YYYY-MM-DD') AS pm,
       to_timestamp('2024-01-01 00:00:00.5', 'YYYY-MM-DD HH24:MI:SS.FF1') AS ff1,
       to_timestamp('2024   01   02', 'YYYY MM DD') AS loose,
       to_timestamp(1e10) AS epoch_num, to_timestamp('-Infinity'::float8) AS neg_inf;
SELECT to_number('1,234.56-', '9G999D99S') AS trail_minus, to_number('(123)', '999PR') AS paren,
       to_number('$1,234.5', 'L9,999.9') AS dollars, to_number('12,454.8-', '99G999D9S') AS doc_example,
       to_number('  42', '9999') AS padded,
       to_number('-34,338,492.654,878', '99G999G999D999G999') AS long_one;
--@ error 22007
SELECT to_timestamp('2000    JUN', 'FXYYYY MON');
SELECT to_timestamp('2024  01 02', 'FXYYYY MM DD') AS fx_numeric;
--@ error 0A000
SELECT to_number('1.2e3', '9.9EEEE');
--@ error 22008
SELECT to_date('2024-02-30', 'YYYY-MM-DD');
--@ error 22008
SELECT to_date('2024-13-01', 'YYYY-MM-DD');
--@ error 22007
SELECT to_date('2024-Foo-01', 'YYYY-Mon-DD');
--@ error 22008
SELECT to_timestamp('25:00', 'HH24:MI');
--@ error 22008
SELECT to_date('2024 366 02', 'YYYY DDD MM');
--@ error 22P02
SELECT to_number('abc', '999');

-- client_min_messages: notices appear and vanish.
CREATE FUNCTION chatty() RETURNS int LANGUAGE plpgsql AS $$
BEGIN
    RAISE DEBUG 'debug line';
    RAISE LOG 'log line';
    RAISE INFO 'info line';
    RAISE NOTICE 'notice line %', to_char('2024-02-29'::date, 'FMDay');
    RAISE WARNING 'warning line' USING DETAIL = 'with detail', HINT = 'and hint';
    RETURN 1;
END $$;
SELECT chatty();
SET client_min_messages = 'warning';
SELECT chatty();
SET client_min_messages = 'error';
SELECT chatty();
SET client_min_messages = 'debug1';
SELECT chatty();
SET client_min_messages = 'log';
SELECT chatty();
--@ error 22023
SET client_min_messages = 'fatal';
RESET client_min_messages;
DROP TABLE IF EXISTS no_such_table;

-- standard_conforming_strings, escape_string_warning and backslash_quote.
SELECT 'a\b' AS std, E'a\\b' AS esc, length('a\b') AS len;
-- Version 19 no longer has non-standard strings or escape_string_warning.
--@ error 0A000
SET standard_conforming_strings = off;
SHOW standard_conforming_strings;
SET standard_conforming_strings = on;
SELECT set_config('standard_conforming_strings', 'true', false) AS scs_true;
--@ error 0A000
SELECT set_config('standard_conforming_strings', 'no', true);
--@ error 42704
SET escape_string_warning = off;
SELECT 'a\\b' AS two_backslashes, length('a\\b') AS len;
SELECT E'it\'s' AS bq_safe;
SET backslash_quote = off;
--@ error 22P06
SELECT E'it\'s';
SELECT E'it''s' AS doubled;
SET backslash_quote = on;
SELECT E'it\'s' AS bq_on;
RESET backslash_quote;

-- array_nulls, transform_null_equals, quote_all_identifiers.
SELECT '{1,NULL,null,"NULL"}'::text[] AS arr, array_length('{1,NULL,null}'::text[], 1) AS len;
SET array_nulls = off;
SELECT '{1,NULL,null,"NULL"}'::text[] AS arr, ('{a,NULL}'::text[])[2] IS NULL AS is_null;
--@ error 22P02
SELECT '{1,NULL}'::int[];
RESET array_nulls;
SELECT id FROM awk WHERE ok = NULL ORDER BY id;
SET transform_null_equals = on;
SELECT id FROM awk WHERE ok = NULL ORDER BY id;
SELECT id FROM awk WHERE NULL = ok ORDER BY id;
RESET transform_null_equals;
CREATE VIEW "Mixed View" AS SELECT id, d AS "Day", m AS amount, snap AS select FROM awk WHERE ok;
SELECT pg_get_viewdef('"Mixed View"'::regclass, true);
SET quote_all_identifiers = on;
SELECT pg_get_viewdef('"Mixed View"'::regclass, true);
SELECT quote_ident('plain') AS qi, format('%I', 'plain') AS fmt_i;
RESET quote_all_identifiers;
SELECT quote_ident('plain') AS qi;

-- search_path decides which function or type a name means.
CREATE SCHEMA s1;
CREATE FUNCTION s1.upper(text) RETURNS text LANGUAGE sql AS $$ SELECT 's1:' || $1 $$;
CREATE FUNCTION public.shout(text) RETURNS text LANGUAGE sql AS $$ SELECT 'public:' || $1 $$;
CREATE FUNCTION s1.shout(text) RETURNS text LANGUAGE sql AS $$ SELECT 's1:' || $1 $$;
CREATE DOMAIN s1.awk AS text CHECK (VALUE <> '');
SHOW search_path;
SELECT upper('x') AS up, shout('x') AS sh, current_schemas(true) AS schemas;
SET search_path = s1, public;
SELECT upper('x') AS up, shout('x') AS sh, current_schemas(true) AS schemas, 'y'::awk AS dom;
SELECT id FROM awk WHERE id = 1;
SET search_path = s1, pg_catalog, public;
SELECT upper('x') AS up, shout('x') AS sh, current_schemas(false) AS schemas;
SET search_path = "$user", nowhere, public;
SELECT current_schemas(false) AS schemas, shout('x') AS sh;
--@ error 42883
SELECT s1_only_fn();
RESET search_path;

-- default_transaction_read_only and default_transaction_isolation.
SET default_transaction_read_only = on;
BEGIN;
SHOW transaction_read_only;
--@ error 25006
INSERT INTO awk (id) VALUES (99);
ROLLBACK;
BEGIN READ WRITE;
INSERT INTO awk (id) VALUES (99);
ROLLBACK;
RESET default_transaction_read_only;
SET default_transaction_isolation = 'serializable';
BEGIN;
SHOW transaction_isolation;
SELECT current_setting('transaction_isolation') AS iso;
COMMIT;
BEGIN ISOLATION LEVEL READ COMMITTED;
SHOW transaction_isolation;
COMMIT;
RESET default_transaction_isolation;
BEGIN;
SELECT 1 AS first;
--@ error 25001
SET transaction_isolation = 'serializable';
ROLLBACK;

-- SET, SET LOCAL and their fate at COMMIT, ROLLBACK and in savepoints.
SET TimeZone = 'UTC';
BEGIN;
SET LOCAL TimeZone = 'Asia/Kathmandu';
SELECT tz FROM awk WHERE id = 1;
COMMIT;
SHOW TimeZone;
BEGIN;
SET DateStyle = 'German';
SELECT d FROM awk WHERE id = 1;
ROLLBACK;
SHOW DateStyle;
BEGIN;
SET IntervalStyle = 'sql_standard';
SAVEPOINT a;
SET IntervalStyle = 'iso_8601';
SET LOCAL DateStyle = 'SQL, DMY';
SELECT iv, d FROM awk WHERE id = 1;
ROLLBACK TO SAVEPOINT a;
SHOW IntervalStyle;
SHOW DateStyle;
SAVEPOINT b;
SET application_name = 'renamed';
RELEASE SAVEPOINT b;
COMMIT;
SHOW IntervalStyle;
SHOW application_name;
SET IntervalStyle = 'postgres';
RESET application_name;
SHOW application_name;
SET LOCAL TimeZone = 'Asia/Kolkata';
SHOW TimeZone;
BEGIN;
SET TimeZone = 'Asia/Kolkata';
SET LOCAL TimeZone = 'Europe/London';
SHOW TimeZone;
COMMIT;
SHOW TimeZone;
BEGIN;
SELECT set_config('TimeZone', 'Australia/Lord_Howe', true) AS local_set, current_setting('TimeZone') AS now_is;
SELECT set_config('myapp.mode', 'trial', false) AS session_set;
--@ error 22012
SELECT 1 / 0;
ROLLBACK;
SHOW TimeZone;
SELECT current_setting('myapp.mode', true) AS after_rollback;

-- Custom dotted parameters, current_setting with missing_ok.
SET myapp.mode = 'live';
SHOW myapp.mode;
SELECT current_setting('myapp.mode') AS mode, current_setting('myapp.nothing', true) AS missing,
       current_setting('nothing.at.all', true) AS deeper;
SET myapp.sub.level = 3;
SHOW myapp.sub.level;
SELECT name, setting, unit, context, source, vartype, boot_val, reset_val FROM pg_settings WHERE name LIKE 'myapp.%' ORDER BY name;
--@ error 42704
SELECT current_setting('myapp.nothing');
--@ error 42704
SET nodot_parameter = 1;
--@ error 42704
SHOW nodot_parameter;
--@ error 42602
SET "myapp.bad name" = 1;
RESET myapp.mode;
SELECT current_setting('myapp.mode', true) AS after_reset;

-- RESET ALL brings back every session value at once.
SET DateStyle = 'Postgres, DMY';
SET IntervalStyle = 'postgres_verbose';
SET bytea_output = 'escape';
SET extra_float_digits = -3;
SET TimeZone = 'Asia/Kathmandu';
SELECT d, tz, iv, b, f8 FROM awk WHERE id = 1;
RESET ALL;
SELECT d, tz, iv, b, f8 FROM awk WHERE id = 1;
SHOW TimeZone;

-- Function-level SET clauses, and SET ... FROM CURRENT.
CREATE FUNCTION as_german(x timestamptz) RETURNS text LANGUAGE sql
    SET DateStyle = 'German' SET TimeZone = 'Europe/London' AS $$ SELECT x::text $$;
SET TimeZone = 'Australia/Lord_Howe';
CREATE FUNCTION as_creator(x timestamptz) RETURNS text LANGUAGE sql
    SET TimeZone FROM CURRENT AS $$ SELECT x::text || ' / ' || current_setting('TimeZone') $$;
SET TimeZone = 'America/New_York';
SELECT id, as_german(tz) AS german, as_creator(tz) AS creator, tz FROM awk WHERE id IN (1, 4, 9) ORDER BY id;
SHOW DateStyle;
SELECT proname, proconfig FROM pg_proc WHERE proname IN ('as_german', 'as_creator') ORDER BY proname;
CREATE FUNCTION fails_inside() RETURNS int LANGUAGE plpgsql SET IntervalStyle = 'iso_8601' AS $$
BEGIN
    RAISE NOTICE 'inside: %', interval '1 day 2 hours';
    RETURN 1 / 0;
END $$;
--@ error 22012
SELECT fails_inside();
SHOW IntervalStyle;
CREATE FUNCTION sets_session() RETURNS text LANGUAGE plpgsql SET extra_float_digits = 0 AS $$
BEGIN
    PERFORM set_config('extra_float_digits', '-5', false);
    RETURN pi()::text;
END $$;
SELECT sets_session() AS inside, pi() AS after;
SHOW extra_float_digits;
ALTER FUNCTION as_german(timestamptz) RESET TimeZone;
SELECT as_german(tz) FROM awk WHERE id = 1;
ALTER FUNCTION as_german(timestamptz) SET DateStyle TO DEFAULT;
SELECT proname, proconfig FROM pg_proc WHERE proname = 'as_german';

-- pg_settings rows for the parameters touched.
SET DateStyle = 'SQL, DMY';
SET lc_monetary = 'de_DE.UTF-8';
SELECT name, setting, unit, context, source, vartype, min_val, max_val, enumvals,
       boot_val, reset_val, pending_restart
FROM pg_settings
WHERE name IN ('TimeZone', 'DateStyle', 'IntervalStyle', 'bytea_output', 'extra_float_digits',
               'lc_monetary', 'lc_numeric', 'lc_time', 'client_min_messages', 'standard_conforming_strings',
               'escape_string_warning', 'backslash_quote', 'array_nulls', 'quote_all_identifiers',
               'search_path', 'transform_null_equals', 'default_transaction_read_only',
               'default_transaction_isolation', 'timezone_abbreviations', 'client_encoding',
               'application_name', 'shared_buffers', 'max_connections', 'log_min_duration_statement',
               'statement_timeout', 'work_mem', 'in_hot_standby', 'server_version_num')
ORDER BY name;
SELECT name, short_desc, category FROM pg_settings WHERE name IN ('DateStyle', 'IntervalStyle', 'extra_float_digits') ORDER BY name;
SET work_mem = '64MB';
SET statement_timeout = '1min';
SELECT name, setting, unit, source FROM pg_settings WHERE name IN ('work_mem', 'statement_timeout') ORDER BY name;
SHOW work_mem;
SHOW statement_timeout;
SET work_mem = 2048;
SHOW work_mem;
SET statement_timeout = '1.5s';
SHOW statement_timeout;
--@ error 22023
SET work_mem = '10 parsecs';
--@ error 22023
SET work_mem = '1kB';
--@ error 22023
SET statement_timeout = -5;

-- Parameters that cannot be set here, as superuser.
--@ error 55P02
SET shared_buffers = '256MB';
--@ error 55P02
SET in_hot_standby = on;
--@ error 55P02
SET server_version_num = 1;
SET TimeZone.Sub = 'x';
SHOW timezone.sub;

-- client_encoding: a reported parameter, and characters it cannot hold.
UPDATE awk SET snap.raw = convert_to('€ é', 'UTF8') WHERE id = 6;
SET client_encoding = 'LATIN1';
SHOW client_encoding;
SELECT id, d, n, f8 FROM awk WHERE id IN (1, 2) ORDER BY id;
-- Money under lc_monetary de_DE carries a euro sign, which LATIN1 lacks.
--@ error 22P05
SELECT id, m FROM awk WHERE id IN (1, 2) ORDER BY id;
--@ error 22P05
SELECT convert_from((snap).raw, 'UTF8') FROM awk WHERE id = 6;
RESET client_encoding;
SELECT convert_from((snap).raw, 'UTF8') AS text_back FROM awk WHERE id = 6;
SET application_name = 'formats';
SHOW application_name;

-- Role and database defaults take effect in a new session.
CREATE ROLE alice LOGIN;
GRANT SELECT ON awk TO alice;
ALTER ROLE alice SET DateStyle = 'SQL, DMY';
ALTER ROLE alice SET TimeZone = 'Asia/Kathmandu';
ALTER ROLE alice SET myapp.mode = 'alice';
ALTER DATABASE postgres SET IntervalStyle = 'iso_8601';
ALTER ROLE alice IN DATABASE postgres SET bytea_output = 'escape';
SELECT r.rolname, s.setconfig FROM pg_db_role_setting s LEFT JOIN pg_roles r ON r.oid = s.setrole
ORDER BY r.rolname NULLS FIRST, s.setdatabase;
--@ session alice user=alice
SHOW DateStyle;
SHOW TimeZone;
SHOW IntervalStyle;
SHOW bytea_output;
SHOW myapp.mode;
SELECT id, d, tz, iv, b FROM awk WHERE id IN (1, 2, 7) ORDER BY id;
SELECT name, setting, source FROM pg_settings WHERE name IN ('DateStyle', 'TimeZone', 'IntervalStyle', 'bytea_output') ORDER BY name;
--@ error 42501
SET log_min_duration_statement = 0;
--@ error 42501
SET session_replication_role = 'replica';
--@ error 55P02
SET max_connections = 10;
--@ error 42501
ALTER ROLE alice SET log_statement = 'all';
SET DateStyle = 'ISO, MDY';
SELECT d FROM awk WHERE id = 1;
RESET DateStyle;
SELECT d FROM awk WHERE id = 1;
--@ disconnect alice
--@ session bob
SHOW IntervalStyle;
SHOW DateStyle;
SELECT iv FROM awk WHERE id = 2;
--@ disconnect bob
--@ session main
ALTER ROLE alice RESET ALL;
ALTER ROLE alice IN DATABASE postgres RESET ALL;
ALTER DATABASE postgres RESET IntervalStyle;
SELECT count(*) AS role_settings_left FROM pg_db_role_setting;
--@ session alice2 user=alice
SHOW DateStyle;
SHOW IntervalStyle;
SELECT d, iv FROM awk WHERE id = 1;
--@ disconnect alice2
--@ session main
SHOW TimeZone;
SELECT * FROM awk ORDER BY id;
