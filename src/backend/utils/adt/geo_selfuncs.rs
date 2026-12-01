/*-------------------------------------------------------------------------
 *
 * geo_selfuncs.rs
 *	  Selectivity routines registered in the operator catalog in the
 *	  "oprrest" and "oprjoin" attributes.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/geo_selfuncs.rs
 *
 * Ported from geo_selfuncs.c.
 *
 *	XXX These are totally bogus.  Perhaps someone will make them do
 *	something reasonable, someday.
 *
 *-------------------------------------------------------------------------
 */

use pg_sys::*;

pg_check_decl!(areasel(_));
pg_check_decl!(areajoinsel(_));
pg_check_decl!(positionsel(_));
pg_check_decl!(positionjoinsel(_));
pg_check_decl!(contsel(_));
pg_check_decl!(contjoinsel(_));

/*
 *	Selectivity functions for geometric operators.  These are bogus -- unless
 *	we know the actual key distribution in the index, we can't make a good
 *	prediction of the selectivity of these operators.
 *
 *	Note: the values used here may look unreasonably small.  Perhaps they
 *	are.  For now, we want to make sure that the optimizer will make use
 *	of a geometric index if one is available, so the selectivity had better
 *	be fairly small.
 *
 *	In general, GiST needs to search multiple subtrees in order to guarantee
 *	that all occurrences of the same key have been found.  Because of this,
 *	the estimated cost for scanning the index ought to be higher than the
 *	output selectivity would indicate.  gistcostestimate(), over in selfuncs.c,
 *	ought to be adjusted accordingly --- but until we can generate somewhat
 *	realistic numbers here, it hardly matters...
 */

/*
 * Selectivity for operators that depend on area, such as "overlap".
 */

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn areasel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(0.005)
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn areajoinsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(0.005)
}

/*
 *	positionsel
 *
 * How likely is a box to be strictly left of (right of, above, below)
 * a given box?
 */

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn positionsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(0.1)
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn positionjoinsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(0.1)
}

/*
 *	contsel -- How likely is a box to contain (be contained by) a given box?
 *
 * This is a tighter constraint than "overlap", so produce a smaller
 * estimate than areasel does.
 */

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn contsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(0.001)
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn contjoinsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(0.001)
}
