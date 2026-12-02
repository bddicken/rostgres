-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Functions by the category of the first argument, range (1 of 1): 73 statements.
-- From datemultirange(daterange) to tstzmultirange(tstzrange).
--@ errors unchecked

-- datemultirange(daterange)
SELECT pg_catalog.datemultirange(NULL::daterange);
SELECT pg_catalog.datemultirange('empty'::daterange);
SELECT pg_catalog.datemultirange('[2000-01-01,2000-02-01)'::daterange);
SELECT pg_catalog.datemultirange('(,)'::daterange);
SELECT pg_catalog.datemultirange('[-infinity,infinity]'::daterange);
SELECT pg_catalog.datemultirange('[2000-01-01,]'::daterange);
SELECT pg_catalog.datemultirange('[2000-01-01,2000-01-01]'::daterange);
SELECT pg_catalog.datemultirange('(2000-01-01,2000-01-02)'::daterange);
-- daterange_canonical(daterange)
SELECT pg_catalog.daterange_canonical(NULL::daterange);
SELECT pg_catalog.daterange_canonical('empty'::daterange);
SELECT pg_catalog.daterange_canonical('[2000-01-01,2000-02-01)'::daterange);
SELECT pg_catalog.daterange_canonical('(,)'::daterange);
SELECT pg_catalog.daterange_canonical('[-infinity,infinity]'::daterange);
SELECT pg_catalog.daterange_canonical('[2000-01-01,]'::daterange);
SELECT pg_catalog.daterange_canonical('[2000-01-01,2000-01-01]'::daterange);
SELECT pg_catalog.daterange_canonical('(2000-01-01,2000-01-02)'::daterange);
-- int4multirange(int4range)
SELECT pg_catalog.int4multirange(NULL::int4range);
SELECT pg_catalog.int4multirange('empty'::int4range);
SELECT pg_catalog.int4multirange('[1,10)'::int4range);
SELECT pg_catalog.int4multirange('(,)'::int4range);
SELECT pg_catalog.int4multirange('[1,]'::int4range);
SELECT pg_catalog.int4multirange('(,5]'::int4range);
SELECT pg_catalog.int4multirange('[-2147483648,2147483647)'::int4range);
SELECT pg_catalog.int4multirange('[3,3]'::int4range);
SELECT pg_catalog.int4multirange('(3,4)'::int4range);
SELECT pg_catalog.int4multirange('[0,1)'::int4range);
-- int4range_canonical(int4range)
SELECT pg_catalog.int4range_canonical(NULL::int4range);
SELECT pg_catalog.int4range_canonical('empty'::int4range);
SELECT pg_catalog.int4range_canonical('[1,10)'::int4range);
SELECT pg_catalog.int4range_canonical('(,)'::int4range);
SELECT pg_catalog.int4range_canonical('[1,]'::int4range);
SELECT pg_catalog.int4range_canonical('(,5]'::int4range);
SELECT pg_catalog.int4range_canonical('[-2147483648,2147483647)'::int4range);
SELECT pg_catalog.int4range_canonical('[3,3]'::int4range);
SELECT pg_catalog.int4range_canonical('(3,4)'::int4range);
SELECT pg_catalog.int4range_canonical('[0,1)'::int4range);
-- int8multirange(int8range)
SELECT pg_catalog.int8multirange(NULL::int8range);
SELECT pg_catalog.int8multirange('empty'::int8range);
SELECT pg_catalog.int8multirange('[1,10)'::int8range);
SELECT pg_catalog.int8multirange('(,)'::int8range);
SELECT pg_catalog.int8multirange('[1,]'::int8range);
SELECT pg_catalog.int8multirange('(,5]'::int8range);
SELECT pg_catalog.int8multirange('[-9223372036854775808,9223372036854775807)'::int8range);
SELECT pg_catalog.int8multirange('[3,3]'::int8range);
-- int8range_canonical(int8range)
SELECT pg_catalog.int8range_canonical(NULL::int8range);
SELECT pg_catalog.int8range_canonical('empty'::int8range);
SELECT pg_catalog.int8range_canonical('[1,10)'::int8range);
SELECT pg_catalog.int8range_canonical('(,)'::int8range);
SELECT pg_catalog.int8range_canonical('[1,]'::int8range);
SELECT pg_catalog.int8range_canonical('(,5]'::int8range);
SELECT pg_catalog.int8range_canonical('[-9223372036854775808,9223372036854775807)'::int8range);
SELECT pg_catalog.int8range_canonical('[3,3]'::int8range);
-- nummultirange(numrange)
SELECT pg_catalog.nummultirange(NULL::numrange);
SELECT pg_catalog.nummultirange('empty'::numrange);
SELECT pg_catalog.nummultirange('[1.5,10)'::numrange);
SELECT pg_catalog.nummultirange('(,)'::numrange);
SELECT pg_catalog.nummultirange('[1.5,]'::numrange);
SELECT pg_catalog.nummultirange('(,-2.5]'::numrange);
SELECT pg_catalog.nummultirange('[-Infinity,Infinity]'::numrange);
SELECT pg_catalog.nummultirange('[0,0]'::numrange);
SELECT pg_catalog.nummultirange('(0,0.001)'::numrange);
-- tsmultirange(tsrange)
SELECT pg_catalog.tsmultirange(NULL::tsrange);
SELECT pg_catalog.tsmultirange('empty'::tsrange);
SELECT pg_catalog.tsmultirange('["2000-01-01 00:00:00","2000-01-02 00:00:00")'::tsrange);
SELECT pg_catalog.tsmultirange('(,)'::tsrange);
SELECT pg_catalog.tsmultirange('[-infinity,infinity]'::tsrange);
SELECT pg_catalog.tsmultirange('["2000-01-01 12:00:00",]'::tsrange);
-- tstzmultirange(tstzrange)
SELECT pg_catalog.tstzmultirange(NULL::tstzrange);
SELECT pg_catalog.tstzmultirange('empty'::tstzrange);
SELECT pg_catalog.tstzmultirange('["2000-01-01 00:00:00+00","2000-01-02 00:00:00+00")'::tstzrange);
SELECT pg_catalog.tstzmultirange('(,)'::tstzrange);
SELECT pg_catalog.tstzmultirange('[-infinity,infinity]'::tstzrange);
SELECT pg_catalog.tstzmultirange('["2000-01-01 12:00:00+05",]'::tstzrange);
