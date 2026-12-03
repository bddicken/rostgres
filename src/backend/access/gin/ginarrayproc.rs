/*-------------------------------------------------------------------------
 *
 * ginarrayproc.rs
 *	  support functions for GIN's indexing of any array
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/gin/ginarrayproc.rs
 *
 * Ported from ginarrayproc.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ginarrayextract(_));
pg_check_decl!(ginarrayextract_2args(_));
pg_check_decl!(ginqueryarrayextract(_));
pg_check_decl!(ginarrayconsistent(_));
pg_check_decl!(ginarraytriconsistent(_));

/* #define GinOverlapStrategy		1 (and the others: ints) */
const GinOverlapStrategy: c_int = 1;
const GinContainsStrategy: c_int = 2;
const GinContainedStrategy: c_int = 3;
const GinEqualStrategy: c_int = 4;

/*
 * extractValue support function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginarrayextract(fcinfo: FunctionCallInfo) -> Datum {
    /* Make copy of array input to ensure it doesn't disappear while in use */
    let array: *mut ArrayType = PG_GETARG_ARRAYTYPE_P_COPY(fcinfo, 0);
    let nkeys: *mut int32 = PG_GETARG_POINTER(fcinfo, 1) as *mut int32;
    let nullFlags: *mut *mut bool = PG_GETARG_POINTER(fcinfo, 2) as *mut *mut bool;
    let mut elmlen: int16 = 0;
    let mut elmbyval: bool = false;
    let mut elmalign: c_char = 0;
    let mut elems: *mut Datum = null_mut();
    let mut nulls: *mut bool = null_mut();
    let mut nelems: c_int = 0;

    get_typlenbyvalalign(
        ARR_ELEMTYPE(array),
        &raw mut elmlen,
        &raw mut elmbyval,
        &raw mut elmalign,
    );

    deconstruct_array(
        array,
        ARR_ELEMTYPE(array),
        elmlen as c_int,
        elmbyval,
        elmalign,
        &raw mut elems,
        &raw mut nulls,
        &raw mut nelems,
    );

    *nkeys = nelems;
    *nullFlags = nulls;

    /* we should not free array, elems[i] points into it */
    PointerGetDatum(elems)
}

/*
 * Formerly, ginarrayextract had only two arguments.  Now it has three,
 * but we still need a pg_proc entry with two args to support reloading
 * pre-9.1 contrib/intarray opclass declarations.  This compatibility
 * function should go away eventually.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginarrayextract_2args(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(ginarrayextract_2args);
    if (PG_NARGS(fcinfo) as c_int) < 3 {
        /* should not happen */
        elog!(ERROR, "ginarrayextract requires three arguments");
    }
    ginarrayextract(fcinfo)
}

/*
 * extractQuery support function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginqueryarrayextract(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(ginqueryarrayextract);
    /* Make copy of array input to ensure it doesn't disappear while in use */
    let array: *mut ArrayType = PG_GETARG_ARRAYTYPE_P_COPY(fcinfo, 0);
    let nkeys: *mut int32 = PG_GETARG_POINTER(fcinfo, 1) as *mut int32;
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 2);
    /*
     * #ifdef NOT_USED
     * bool	  **pmatch = (bool **) PG_GETARG_POINTER(3);
     * Pointer    *extra_data = (Pointer *) PG_GETARG_POINTER(4);
     * #endif
     */
    let nullFlags: *mut *mut bool = PG_GETARG_POINTER(fcinfo, 5) as *mut *mut bool;
    let searchMode: *mut int32 = PG_GETARG_POINTER(fcinfo, 6) as *mut int32;
    let mut elmlen: int16 = 0;
    let mut elmbyval: bool = false;
    let mut elmalign: c_char = 0;
    let mut elems: *mut Datum = null_mut();
    let mut nulls: *mut bool = null_mut();
    let mut nelems: c_int = 0;

    get_typlenbyvalalign(
        ARR_ELEMTYPE(array),
        &raw mut elmlen,
        &raw mut elmbyval,
        &raw mut elmalign,
    );

    deconstruct_array(
        array,
        ARR_ELEMTYPE(array),
        elmlen as c_int,
        elmbyval,
        elmalign,
        &raw mut elems,
        &raw mut nulls,
        &raw mut nelems,
    );

    *nkeys = nelems;
    *nullFlags = nulls;

    match strategy as c_int {
        GinOverlapStrategy => {
            *searchMode = GIN_SEARCH_MODE_DEFAULT;
        }
        GinContainsStrategy => {
            if nelems > 0 {
                *searchMode = GIN_SEARCH_MODE_DEFAULT;
            } else {
                /* everything contains the empty set */
                *searchMode = GIN_SEARCH_MODE_ALL;
            }
        }
        GinContainedStrategy => {
            /* empty set is contained in everything */
            *searchMode = GIN_SEARCH_MODE_INCLUDE_EMPTY;
        }
        GinEqualStrategy => {
            if nelems > 0 {
                *searchMode = GIN_SEARCH_MODE_DEFAULT;
            } else {
                *searchMode = GIN_SEARCH_MODE_INCLUDE_EMPTY;
            }
        }
        _ => {
            elog!(
                ERROR,
                "ginqueryarrayextract: unknown strategy number: %d",
                strategy as c_int
            );
        }
    }

    /* we should not free array, elems[i] points into it */
    PointerGetDatum(elems)
}

/*
 * consistent support function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginarrayconsistent(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(ginarrayconsistent);
    let check: *mut bool = PG_GETARG_POINTER(fcinfo, 0) as *mut bool;
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 1);
    /*
     * #ifdef NOT_USED
     * ArrayType  *query = PG_GETARG_ARRAYTYPE_P(2);
     * #endif
     */
    let nkeys: int32 = PG_GETARG_INT32(fcinfo, 3);
    /*
     * #ifdef NOT_USED
     * Pointer    *extra_data = (Pointer *) PG_GETARG_POINTER(4);
     * #endif
     */
    let recheck: *mut bool = PG_GETARG_POINTER(fcinfo, 5) as *mut bool;
    /*
     * #ifdef NOT_USED
     * Datum	   *queryKeys = (Datum *) PG_GETARG_POINTER(6);
     * #endif
     */
    let nullFlags: *mut bool = PG_GETARG_POINTER(fcinfo, 7) as *mut bool;
    let mut res: bool;
    let mut i: int32;

    match strategy as c_int {
        GinOverlapStrategy => {
            /* result is not lossy */
            *recheck = false;
            /* must have a match for at least one non-null element */
            res = false;
            i = 0;
            while i < nkeys {
                if *check.offset(i as isize) && !*nullFlags.offset(i as isize) {
                    res = true;
                    break;
                }
                i += 1;
            }
        }
        GinContainsStrategy => {
            /* result is not lossy */
            *recheck = false;
            /* must have all elements in check[] true, and no nulls */
            res = true;
            i = 0;
            while i < nkeys {
                if !*check.offset(i as isize) || *nullFlags.offset(i as isize) {
                    res = false;
                    break;
                }
                i += 1;
            }
        }
        GinContainedStrategy => {
            /* we will need recheck */
            *recheck = true;
            /* can't do anything else useful here */
            res = true;
        }
        GinEqualStrategy => {
            /* we will need recheck */
            *recheck = true;

            /*
             * Must have all elements in check[] true; no discrimination
             * against nulls here.  This is because array_contain_compare and
             * array_eq handle nulls differently ...
             */
            res = true;
            i = 0;
            while i < nkeys {
                if !*check.offset(i as isize) {
                    res = false;
                    break;
                }
                i += 1;
            }
        }
        _ => {
            elog!(
                ERROR,
                "ginarrayconsistent: unknown strategy number: %d",
                strategy as c_int
            );
            /* res = false; */
        }
    }

    BoolGetDatum(res)
}

/*
 * triconsistent support function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginarraytriconsistent(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(ginarraytriconsistent);
    let check: *mut GinTernaryValue = PG_GETARG_POINTER(fcinfo, 0) as *mut GinTernaryValue;
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 1);
    /*
     * #ifdef NOT_USED
     * ArrayType  *query = PG_GETARG_ARRAYTYPE_P(2);
     * #endif
     */
    let nkeys: int32 = PG_GETARG_INT32(fcinfo, 3);
    /*
     * #ifdef NOT_USED
     * Pointer    *extra_data = (Pointer *) PG_GETARG_POINTER(4);
     * Datum	   *queryKeys = (Datum *) PG_GETARG_POINTER(5);
     * #endif
     */
    let nullFlags: *mut bool = PG_GETARG_POINTER(fcinfo, 6) as *mut bool;
    let mut res: GinTernaryValue;
    let mut i: int32;

    match strategy as c_int {
        GinOverlapStrategy => {
            /* must have a match for at least one non-null element */
            res = GIN_FALSE as GinTernaryValue;
            i = 0;
            while i < nkeys {
                if !*nullFlags.offset(i as isize) {
                    if *check.offset(i as isize) as c_int == GIN_TRUE {
                        res = GIN_TRUE as GinTernaryValue;
                        break;
                    } else if *check.offset(i as isize) as c_int == GIN_MAYBE
                        && res as c_int == GIN_FALSE
                    {
                        res = GIN_MAYBE as GinTernaryValue;
                    }
                }
                i += 1;
            }
        }
        GinContainsStrategy => {
            /* must have all elements in check[] true, and no nulls */
            res = GIN_TRUE as GinTernaryValue;
            i = 0;
            while i < nkeys {
                if *check.offset(i as isize) as c_int == GIN_FALSE || *nullFlags.offset(i as isize)
                {
                    res = GIN_FALSE as GinTernaryValue;
                    break;
                }
                if *check.offset(i as isize) as c_int == GIN_MAYBE {
                    res = GIN_MAYBE as GinTernaryValue;
                }
                i += 1;
            }
        }
        GinContainedStrategy => {
            /* can't do anything else useful here */
            res = GIN_MAYBE as GinTernaryValue;
        }
        GinEqualStrategy => {
            /*
             * Must have all elements in check[] true; no discrimination
             * against nulls here.  This is because array_contain_compare and
             * array_eq handle nulls differently ...
             */
            res = GIN_MAYBE as GinTernaryValue;
            i = 0;
            while i < nkeys {
                if *check.offset(i as isize) as c_int == GIN_FALSE {
                    res = GIN_FALSE as GinTernaryValue;
                    break;
                }
                i += 1;
            }
        }
        _ => {
            elog!(
                ERROR,
                "ginarrayconsistent: unknown strategy number: %d",
                strategy as c_int
            );
            /* res = false; */
        }
    }

    /* PG_RETURN_GIN_TERNARY_VALUE(res) */
    GinTernaryValueGetDatum(res)
}
