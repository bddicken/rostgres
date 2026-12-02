-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Operators by the category of the left operand, bool (1 of 1): 54 statements.
-- From <(bool, bool) to >=(bool, bool).
--@ errors unchecked

-- <(bool, bool)
SELECT NULL::bool OPERATOR(pg_catalog.<) NULL::bool;
SELECT NULL::bool OPERATOR(pg_catalog.<) 't'::bool;
SELECT NULL::bool OPERATOR(pg_catalog.<) 'f'::bool;
SELECT 't'::bool OPERATOR(pg_catalog.<) NULL::bool;
SELECT 't'::bool OPERATOR(pg_catalog.<) 't'::bool;
SELECT 't'::bool OPERATOR(pg_catalog.<) 'f'::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.<) NULL::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.<) 't'::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.<) 'f'::bool;
-- <=(bool, bool)
SELECT NULL::bool OPERATOR(pg_catalog.<=) NULL::bool;
SELECT NULL::bool OPERATOR(pg_catalog.<=) 't'::bool;
SELECT NULL::bool OPERATOR(pg_catalog.<=) 'f'::bool;
SELECT 't'::bool OPERATOR(pg_catalog.<=) NULL::bool;
SELECT 't'::bool OPERATOR(pg_catalog.<=) 't'::bool;
SELECT 't'::bool OPERATOR(pg_catalog.<=) 'f'::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.<=) NULL::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.<=) 't'::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.<=) 'f'::bool;
-- <>(bool, bool)
SELECT NULL::bool OPERATOR(pg_catalog.<>) NULL::bool;
SELECT NULL::bool OPERATOR(pg_catalog.<>) 't'::bool;
SELECT NULL::bool OPERATOR(pg_catalog.<>) 'f'::bool;
SELECT 't'::bool OPERATOR(pg_catalog.<>) NULL::bool;
SELECT 't'::bool OPERATOR(pg_catalog.<>) 't'::bool;
SELECT 't'::bool OPERATOR(pg_catalog.<>) 'f'::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.<>) NULL::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.<>) 't'::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.<>) 'f'::bool;
-- =(bool, bool)
SELECT NULL::bool OPERATOR(pg_catalog.=) NULL::bool;
SELECT NULL::bool OPERATOR(pg_catalog.=) 't'::bool;
SELECT NULL::bool OPERATOR(pg_catalog.=) 'f'::bool;
SELECT 't'::bool OPERATOR(pg_catalog.=) NULL::bool;
SELECT 't'::bool OPERATOR(pg_catalog.=) 't'::bool;
SELECT 't'::bool OPERATOR(pg_catalog.=) 'f'::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.=) NULL::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.=) 't'::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.=) 'f'::bool;
-- >(bool, bool)
SELECT NULL::bool OPERATOR(pg_catalog.>) NULL::bool;
SELECT NULL::bool OPERATOR(pg_catalog.>) 't'::bool;
SELECT NULL::bool OPERATOR(pg_catalog.>) 'f'::bool;
SELECT 't'::bool OPERATOR(pg_catalog.>) NULL::bool;
SELECT 't'::bool OPERATOR(pg_catalog.>) 't'::bool;
SELECT 't'::bool OPERATOR(pg_catalog.>) 'f'::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.>) NULL::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.>) 't'::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.>) 'f'::bool;
-- >=(bool, bool)
SELECT NULL::bool OPERATOR(pg_catalog.>=) NULL::bool;
SELECT NULL::bool OPERATOR(pg_catalog.>=) 't'::bool;
SELECT NULL::bool OPERATOR(pg_catalog.>=) 'f'::bool;
SELECT 't'::bool OPERATOR(pg_catalog.>=) NULL::bool;
SELECT 't'::bool OPERATOR(pg_catalog.>=) 't'::bool;
SELECT 't'::bool OPERATOR(pg_catalog.>=) 'f'::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.>=) NULL::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.>=) 't'::bool;
SELECT 'f'::bool OPERATOR(pg_catalog.>=) 'f'::bool;
