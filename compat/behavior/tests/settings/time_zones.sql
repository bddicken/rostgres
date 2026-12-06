-- Time zone names: how a name given by a user is resolved to a zone
-- (pgtz.c: the zone file found whatever the case of the name, the name the
-- server then reports, POSIX specifications, fixed offsets), the list of
-- zones the server knows, and the two settings that hold a zone.  Every
-- value shown is for a fixed moment, so that nothing depends on the day the
-- test runs; where the clock is read only the shape of the answer is
-- compared.
--
-- pgtz.c and strftime.c are ported; localtime.c (the zone file reader and
-- the conversion itself) is not: it is the C on both sides, and after the
-- port it reads zone files through the Rust pg_open_tzfile.

--@ config log_timezone = 'europe/berlin'

CREATE TABLE moments (id int PRIMARY KEY, at timestamptz);
SET timezone = 'UTC';
INSERT INTO moments VALUES
    (1, '2026-01-15 12:00:00+00'),
    (2, '2026-07-15 12:00:00+00'),
    (3, '2026-03-08 06:59:59+00'),   -- one second before US spring forward
    (4, '2026-03-08 07:00:00+00'),
    (5, '2026-11-01 05:59:59+00'),   -- one second before US fall back
    (6, '2026-11-01 06:00:00+00'),
    (7, '1883-11-18 16:59:59+00'),   -- before standard time in New York
    (8, '0001-01-01 00:00:00+00'),
    (9, '9999-12-31 23:59:59+00');

-- the name as the zone database spells it, and in other cases: the server
-- reports the database's spelling
SET timezone = 'America/New_York';
SHOW timezone;
SELECT id, at FROM moments ORDER BY id;
SET timezone = 'america/new_york';
SHOW timezone;
SET timezone = 'AMERICA/NEW_YORK';
SHOW timezone;
SET timezone = 'aMeRiCa/nEw_YoRk';
SHOW timezone;
SELECT id, at FROM moments ORDER BY id;
SET timezone = 'america/argentina/buenos_aires';
SHOW timezone;
SELECT id, at FROM moments ORDER BY id;
SET timezone = 'europe/BERLIN';
SHOW timezone;
SET timezone = 'asia/kolkata';
SHOW timezone;
SELECT id, at FROM moments ORDER BY id;
SET timezone = 'utc';
SHOW timezone;
SET timezone = 'gmt';
SHOW timezone;
SET timezone = 'Etc/gmt+5';
SHOW timezone;
SET timezone = 'zulu';
SHOW timezone;

-- a leading colon is taken off the name of a zone file
SET timezone = ':America/New_York';
SHOW timezone;
SET timezone = ':europe/berlin';
SHOW timezone;

-- POSIX specifications: not files, parsed; the name is kept in upper case
SET timezone = 'EST5EDT';
SHOW timezone;
SELECT id, at FROM moments ORDER BY id;
SET timezone = 'est5edt';
SHOW timezone;
SET timezone = 'ABC5';
SHOW timezone;
SELECT id, at FROM moments ORDER BY id;
SET timezone = 'abc5def,M3.2.0,M11.1.0';
SHOW timezone;
SELECT id, at FROM moments ORDER BY id;
SET timezone = '<+03>-3';
SHOW timezone;
SELECT id, at FROM moments ORDER BY id;
SET timezone = 'XYZ-5:30';
SHOW timezone;
--@ error 22023
SET timezone = ':ABC5';
--@ error 22023
SET timezone = ':<+03>-3';

-- names that are no zone and no specification
--@ error 22023
SET timezone = 'America/Nowhere';
--@ error 22023
SET timezone = 'America';
--@ error 22023
SET timezone = 'America/';
--@ error 22023
SET timezone = '/America/New_York';
--@ error 22023
SET timezone = 'America//New_York';
--@ error 22023
SET timezone = '../timezone/UTC';
--@ error 22023
SET timezone = '.';
--@ error 22023
SET timezone = '';
--@ error 22023
SET timezone = ' America/New_York';
--@ error 22023
SET timezone = 'America/New_York ';
--@ error 22023
SET timezone = 'posixrules/x';
SHOW timezone;

-- a name of 255 characters is looked up; one of 256 is refused before that
--@ error 22023
SELECT set_config('timezone', repeat('a', 255), false);
--@ error 22023
SELECT set_config('timezone', repeat('a', 256), false);
--@ error 22023
SELECT set_config('timezone', repeat('America/', 31) || 'New_Yor', false);
SELECT set_config('timezone', 'UTC' || repeat('0', 252), false);
--@ error 22023
SELECT set_config('timezone', 'UTC' || repeat('0', 253), false);
SHOW timezone;

-- fixed offsets, which make a name of their own
SET TIME ZONE INTERVAL '+05:30' HOUR TO MINUTE;
SHOW timezone;
SELECT id, at FROM moments ORDER BY id;
SET TIME ZONE INTERVAL '-08:00' HOUR TO MINUTE;
SHOW timezone;
SET TIME ZONE INTERVAL '+00:00' HOUR TO MINUTE;
SHOW timezone;
SET TIME ZONE INTERVAL '-03:30:45';
SHOW timezone;
SELECT id, at FROM moments ORDER BY id;
SET TIME ZONE INTERVAL '+15:59:59';
SHOW timezone;
SET TIME ZONE INTERVAL '-15:59:59';
SHOW timezone;
SET TIME ZONE 5.5;
SHOW timezone;
SET TIME ZONE -8;
SHOW timezone;
SET TIME ZONE 0;
SHOW timezone;
SET TIME ZONE 12.75;
SHOW timezone;
SELECT id, at FROM moments ORDER BY id;
--@ error 22023
SET TIME ZONE INTERVAL '1 month';
--@ error 22023
SET TIME ZONE INTERVAL '1 day';
--@ error 22023
SET TIME ZONE 170;
SET TIME ZONE LOCAL;
SHOW timezone;
SET TIME ZONE DEFAULT;
SHOW timezone;

-- the same lookups from expressions
SET timezone = 'UTC';
SELECT id, at AT TIME ZONE 'america/new_york' AS ny, at AT TIME ZONE 'ASIA/KOLKATA' AS kol,
       at AT TIME ZONE 'EST5EDT' AS posix, at AT TIME ZONE '<+03>-3' AS plus3
FROM moments ORDER BY id;
SELECT '2026-01-15 12:00:00 america/new_york'::timestamptz,
       '2026-07-15 12:00:00 Europe/BERLIN'::timestamptz,
       '2026-07-15 12:00:00 est5edt'::timestamptz;
SELECT timezone('aMeRiCa/nEw_YoRk', '2026-07-15 12:00:00'::timestamp);
--@ error 22023
SELECT '2026-01-15 12:00:00'::timestamptz AT TIME ZONE 'America/Nowhere';
--@ error 22023
SELECT '2026-01-15 12:00:00 America/Nowhere'::timestamptz;
SELECT to_char(at, 'YYYY-MM-DD HH24:MI:SS TZ OF TZH:TZM'), to_char(at AT TIME ZONE 'UTC', 'IYYY-IW-ID')
FROM moments WHERE id < 8 ORDER BY id;
SET timezone = 'america/new_york';
SELECT to_char(at, 'YYYY-MM-DD HH24:MI:SS TZ OF TZH:TZM tz') FROM moments WHERE id < 8 ORDER BY id;

-- the zones the server knows: every name, in order; each can be set in the
-- spelling listed, in lower and in upper case, and reports itself the same
SELECT count(*) FROM pg_timezone_names;
SELECT name FROM pg_timezone_names ORDER BY name COLLATE "C";
SELECT count(*) AS loaded_all,
       count(*) FILTER (WHERE (TIMESTAMPTZ '2026-01-15 12:00:00+00' AT TIME ZONE name) IS NOT NULL) AS converted,
       count(*) FILTER (WHERE (TIMESTAMPTZ '2026-01-15 12:00:00+00' AT TIME ZONE lower(name))
                             = (TIMESTAMPTZ '2026-01-15 12:00:00+00' AT TIME ZONE name)) AS same_in_lower,
       count(*) FILTER (WHERE (TIMESTAMPTZ '2026-07-15 12:00:00+00' AT TIME ZONE upper(name))
                             = (TIMESTAMPTZ '2026-07-15 12:00:00+00' AT TIME ZONE name)) AS same_in_upper
FROM pg_timezone_names;
SELECT name, (TIMESTAMPTZ '2026-01-15 12:00:00+00' AT TIME ZONE name) AS winter,
             (TIMESTAMPTZ '2026-07-15 12:00:00+00' AT TIME ZONE name) AS summer
FROM pg_timezone_names ORDER BY name COLLATE "C";
CREATE FUNCTION reports_as(zone text) RETURNS text LANGUAGE plpgsql AS $$
BEGIN
    PERFORM set_config('timezone', zone, true);
    RETURN current_setting('timezone');
END $$;
BEGIN;
SELECT count(*) AS zones, count(*) FILTER (WHERE reports_as(lower(name)) = name) AS lower_gives_name,
       count(*) FILTER (WHERE reports_as(upper(name)) = name) AS upper_gives_name
FROM pg_timezone_names;
SELECT name, reports_as(lower(name)) FROM pg_timezone_names
WHERE reports_as(lower(name)) <> name ORDER BY name COLLATE "C";
ROLLBACK;
SELECT count(*) FROM pg_timezone_abbrevs;
SELECT abbrev, utc_offset, is_dst FROM pg_timezone_abbrevs ORDER BY abbrev COLLATE "C", utc_offset, is_dst;

-- the zone of the log, a setting of its own, given to this test's cluster
-- in lower case in postgresql.conf; a session cannot change it
SHOW log_timezone;
--@ error 55P02
SET log_timezone = 'EST5EDT';
SELECT name, setting, source FROM pg_settings WHERE name IN ('log_timezone', 'TimeZone') ORDER BY name;

-- as defaults of a role and of a database, and in a function's SET clause
CREATE ROLE traveller LOGIN;
ALTER ROLE traveller SET timezone = 'asia/tokyo';
--@ session far user=traveller
SHOW timezone;
SELECT TIMESTAMPTZ '2026-01-15 12:00:00+00';
--@ disconnect far
--@ session main
SELECT rolname, rolconfig FROM pg_roles WHERE rolname = 'traveller';
--@ error 22023
ALTER ROLE traveller SET timezone = 'Asia/Nowhere';
CREATE FUNCTION noon_in_lima() RETURNS text LANGUAGE sql SET timezone = 'america/lima'
    AS $$ SELECT current_setting('timezone') || ' ' || (TIMESTAMPTZ '2026-01-15 17:00:00+00')::text $$;
SELECT noon_in_lima();
SHOW timezone;

-- strftime.c formats timeofday(): only its shape can be compared
SET timezone = 'asia/kolkata';
SELECT timeofday() ~ '^(Mon|Tue|Wed|Thu|Fri|Sat|Sun) (Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec) [0-3][0-9] [0-2][0-9]:[0-5][0-9]:[0-6][0-9]\.[0-9]{6} [0-9]{4} IST$';
SET timezone = 'UTC';
SELECT timeofday() ~ '^(Mon|Tue|Wed|Thu|Fri|Sat|Sun) (Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec) [0-3][0-9] [0-2][0-9]:[0-5][0-9]:[0-6][0-9]\.[0-9]{6} [0-9]{4} UTC$';
SET timezone = '<+03>-3';
SELECT timeofday() ~ ' [0-9]{4} \+03$';
SELECT jit_is_available_text.v FROM (SELECT pg_jit_available()::text) AS jit_is_available_text(v);
SHOW jit_provider;
