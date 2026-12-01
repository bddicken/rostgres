-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Casts by the category of the source type, range (1 of 1): 47 statements.
-- From daterange -> datemultirange to tstzrange -> tstzmultirange.
--@ errors unchecked

-- daterange -> datemultirange
SELECT CAST(NULL::daterange AS datemultirange);
SELECT CAST('empty'::daterange AS datemultirange);
SELECT CAST('[2000-01-01,2000-02-01)'::daterange AS datemultirange);
SELECT CAST('(,)'::daterange AS datemultirange);
SELECT CAST('[-infinity,infinity]'::daterange AS datemultirange);
SELECT CAST('[2000-01-01,]'::daterange AS datemultirange);
SELECT CAST('[2000-01-01,2000-01-01]'::daterange AS datemultirange);
SELECT CAST('(2000-01-01,2000-01-02)'::daterange AS datemultirange);
-- int4range -> int4multirange
SELECT CAST(NULL::int4range AS int4multirange);
SELECT CAST('empty'::int4range AS int4multirange);
SELECT CAST('[1,10)'::int4range AS int4multirange);
SELECT CAST('(,)'::int4range AS int4multirange);
SELECT CAST('[1,]'::int4range AS int4multirange);
SELECT CAST('(,5]'::int4range AS int4multirange);
SELECT CAST('[-2147483648,2147483647)'::int4range AS int4multirange);
SELECT CAST('[3,3]'::int4range AS int4multirange);
SELECT CAST('(3,4)'::int4range AS int4multirange);
SELECT CAST('[0,1)'::int4range AS int4multirange);
-- int8range -> int8multirange
SELECT CAST(NULL::int8range AS int8multirange);
SELECT CAST('empty'::int8range AS int8multirange);
SELECT CAST('[1,10)'::int8range AS int8multirange);
SELECT CAST('(,)'::int8range AS int8multirange);
SELECT CAST('[1,]'::int8range AS int8multirange);
SELECT CAST('(,5]'::int8range AS int8multirange);
SELECT CAST('[-9223372036854775808,9223372036854775807)'::int8range AS int8multirange);
SELECT CAST('[3,3]'::int8range AS int8multirange);
-- numrange -> nummultirange
SELECT CAST(NULL::numrange AS nummultirange);
SELECT CAST('empty'::numrange AS nummultirange);
SELECT CAST('[1.5,10)'::numrange AS nummultirange);
SELECT CAST('(,)'::numrange AS nummultirange);
SELECT CAST('[1.5,]'::numrange AS nummultirange);
SELECT CAST('(,-2.5]'::numrange AS nummultirange);
SELECT CAST('[-Infinity,Infinity]'::numrange AS nummultirange);
SELECT CAST('[0,0]'::numrange AS nummultirange);
SELECT CAST('(0,0.001)'::numrange AS nummultirange);
-- tsrange -> tsmultirange
SELECT CAST(NULL::tsrange AS tsmultirange);
SELECT CAST('empty'::tsrange AS tsmultirange);
SELECT CAST('["2000-01-01 00:00:00","2000-01-02 00:00:00")'::tsrange AS tsmultirange);
SELECT CAST('(,)'::tsrange AS tsmultirange);
SELECT CAST('[-infinity,infinity]'::tsrange AS tsmultirange);
SELECT CAST('["2000-01-01 12:00:00",]'::tsrange AS tsmultirange);
-- tstzrange -> tstzmultirange
SELECT CAST(NULL::tstzrange AS tstzmultirange);
SELECT CAST('empty'::tstzrange AS tstzmultirange);
SELECT CAST('["2000-01-01 00:00:00+00","2000-01-02 00:00:00+00")'::tstzrange AS tstzmultirange);
SELECT CAST('(,)'::tstzrange AS tstzmultirange);
SELECT CAST('[-infinity,infinity]'::tstzrange AS tstzmultirange);
SELECT CAST('["2000-01-01 12:00:00+05",]'::tstzrange AS tstzmultirange);
