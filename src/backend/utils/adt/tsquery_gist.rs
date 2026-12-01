/*-------------------------------------------------------------------------
 *
 * tsquery_gist.rs
 *	  GiST index support for tsquery
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/tsquery_gist.rs
 *
 * Ported from tsquery_gist.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_double, c_float, c_int, c_void};
use core::mem::size_of;

use pg_sys::libc::abs;
use pg_sys::*;

pg_check_decl!(gtsquery_compress(_));
pg_check_decl!(gtsquery_consistent(_));
pg_check_decl!(gtsquery_union(_));
pg_check_decl!(gtsquery_same(_));
pg_check_decl!(gtsquery_penalty(_));
pg_check_decl!(gtsquery_picksplit(_));
pg_check_decl!(gtsquery_consistent_oldsig(_));

/*
 * #define GETENTRY(vec,pos) DatumGetTSQuerySign((vec)->vector[pos].key)
 *
 * The C subscripts with an int in one place and an OffsetNumber in the
 * others.  The twin takes an int; a caller with an OffsetNumber writes the
 * promotion to int that the C applies to it.
 */
#[inline(always)]
unsafe fn GETENTRY(vec: *mut GistEntryVector, pos: c_int) -> TSQuerySign {
    DatumGetTSQuerySign(
        (*(&raw mut (*vec).vector)
            .cast::<GISTENTRY>()
            .offset(pos as isize))
        .key,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsquery_compress(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let mut retval: *mut GISTENTRY = entry;

    if (*entry).leafkey {
        let sign: TSQuerySign;

        retval = palloc_object::<GISTENTRY>();
        sign = makeTSQuerySign(DatumGetTSQuery((*entry).key));

        gistentryinit(
            retval,
            TSQuerySignGetDatum(sign),
            (*entry).rel,
            (*entry).page,
            (*entry).offset,
            false,
        );
    }

    PointerGetDatum(retval)
}

/*
 * We do not need a decompress function, because the other gtsquery
 * support functions work with the compressed representation.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsquery_consistent(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 1);
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 2) as StrategyNumber;
    /*
     * #ifdef NOT_USED
     * Oid			subtype = PG_GETARG_OID(3);
     * #endif
     */
    let recheck: *mut bool = PG_GETARG_POINTER(fcinfo, 4) as *mut bool;
    let key: TSQuerySign = DatumGetTSQuerySign((*entry).key);
    let sq: TSQuerySign = makeTSQuerySign(query);
    let retval: bool;

    /* All cases served by this function are inexact */
    *recheck = true;

    /* strategy is promoted to int for the switch */
    match strategy as c_int {
        RTContainsStrategyNumber => {
            if GIST_LEAF(entry) != 0 {
                retval = (key & sq) == sq;
            } else {
                retval = (key & sq) != 0;
            }
        }
        RTContainedByStrategyNumber => {
            if GIST_LEAF(entry) != 0 {
                retval = (key & sq) == key;
            } else {
                retval = (key & sq) != 0;
            }
        }
        _ => {
            retval = false;
        }
    }
    BoolGetDatum(retval)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsquery_union(fcinfo: FunctionCallInfo) -> Datum {
    let entryvec: *mut GistEntryVector = PG_GETARG_POINTER(fcinfo, 0) as *mut GistEntryVector;
    let size: *mut c_int = PG_GETARG_POINTER(fcinfo, 1) as *mut c_int;
    let mut sign: TSQuerySign;
    let mut i: c_int;

    sign = 0;

    i = 0;
    while i < (*entryvec).n {
        sign |= GETENTRY(entryvec, i);
        i += 1;
    }

    *size = size_of::<TSQuerySign>() as c_int;

    TSQuerySignGetDatum(sign)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsquery_same(fcinfo: FunctionCallInfo) -> Datum {
    let a: TSQuerySign = PG_GETARG_TSQUERYSIGN(fcinfo, 0);
    let b: TSQuerySign = PG_GETARG_TSQUERYSIGN(fcinfo, 1);
    let result: *mut bool = PG_GETARG_POINTER(fcinfo, 2) as *mut bool;

    *result = a == b;

    PointerGetDatum(result)
}

unsafe fn sizebitvec(sign: TSQuerySign) -> c_int {
    let mut size: c_int = 0;
    let mut i: c_int;

    /*
     * i is converted to size_t for the comparison with TSQS_SIGLEN.  The
     * int 0x01 is converted to uint64 for the &, and so is size for the +=;
     * the sum is converted back to int by the assignment.
     */
    i = 0;
    while (i as usize) < TSQS_SIGLEN {
        size = (size as uint64).wrapping_add(0x01 & (sign >> i)) as c_int;
        i += 1;
    }

    size
}

unsafe fn hemdist(a: TSQuerySign, b: TSQuerySign) -> c_int {
    let res: TSQuerySign = a ^ b;

    sizebitvec(res)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsquery_penalty(fcinfo: FunctionCallInfo) -> Datum {
    let origval: TSQuerySign =
        DatumGetTSQuerySign((*(PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY)).key);
    let newval: TSQuerySign =
        DatumGetTSQuerySign((*(PG_GETARG_POINTER(fcinfo, 1) as *mut GISTENTRY)).key);
    let penalty: *mut c_float = PG_GETARG_POINTER(fcinfo, 2) as *mut c_float;

    *penalty = hemdist(origval, newval) as c_float;

    PointerGetDatum(penalty)
}

#[repr(C)]
#[allow(clippy::upper_case_acronyms)] /* the C's name */
struct SPLITCOST {
    pos: OffsetNumber,
    cost: int32,
}

/* A qsort comparator, called from C: hence the C ABI. */
unsafe extern "C" fn comparecost(a: *const c_void, b: *const c_void) -> c_int {
    pg_cmp_s32(
        (*(a as *const SPLITCOST)).cost,
        (*(b as *const SPLITCOST)).cost,
    )
}

/*
 * #define WISH_F(a,b,c) (double)( -(double)(((a)-(b))*((a)-(b))*((a)-(b)))*(c) )
 *
 * a and b are ints wherever this is used, and the cube of their difference
 * is computed in int.
 */
#[inline(always)]
fn WISH_F(a: c_int, b: c_int, c: c_double) -> c_double {
    (-(a.wrapping_sub(b)
        .wrapping_mul(a.wrapping_sub(b))
        .wrapping_mul(a.wrapping_sub(b)) as c_double)
        * c) as c_double
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsquery_picksplit(fcinfo: FunctionCallInfo) -> Datum {
    let entryvec: *mut GistEntryVector = PG_GETARG_POINTER(fcinfo, 0) as *mut GistEntryVector;
    let v: *mut GIST_SPLITVEC = PG_GETARG_POINTER(fcinfo, 1) as *mut GIST_SPLITVEC;
    /* int32 - int, truncated to OffsetNumber by the initialization */
    let mut maxoff: OffsetNumber = (*entryvec).n.wrapping_sub(2) as OffsetNumber;
    let mut k: OffsetNumber;
    let mut j: OffsetNumber;
    let mut datum_l: TSQuerySign;
    let mut datum_r: TSQuerySign;
    let mut size_alpha: int32;
    let mut size_beta: int32;
    let mut size_waste: int32;
    let mut waste: int32 = -1;
    let nbytes: int32;
    let mut seed_1: OffsetNumber = 0;
    let mut seed_2: OffsetNumber = 0;
    let mut left: *mut OffsetNumber;
    let mut right: *mut OffsetNumber;

    let costvector: *mut SPLITCOST;

    /*
     * maxoff is promoted to int for the addition; the product with a size_t
     * is computed in size_t and converted to int32 by the assignment.
     */
    nbytes = ((maxoff as c_int + 2) as usize).wrapping_mul(size_of::<OffsetNumber>()) as int32;
    /* left = v->spl_left = (OffsetNumber *) palloc(nbytes); */
    (*v).spl_left = palloc(nbytes as Size) as *mut OffsetNumber;
    left = (*v).spl_left;
    /* right = v->spl_right = (OffsetNumber *) palloc(nbytes); */
    (*v).spl_right = palloc(nbytes as Size) as *mut OffsetNumber;
    right = (*v).spl_right;
    /* v->spl_nleft = v->spl_nright = 0; */
    (*v).spl_nright = 0;
    (*v).spl_nleft = (*v).spl_nright;

    k = FirstOffsetNumber;
    while k < maxoff {
        j = OffsetNumberNext(k);
        while j <= maxoff {
            size_waste = hemdist(
                GETENTRY(entryvec, j as c_int),
                GETENTRY(entryvec, k as c_int),
            );
            if size_waste > waste {
                waste = size_waste;
                seed_1 = k;
                seed_2 = j;
            }
            j = OffsetNumberNext(j);
        }
        k = OffsetNumberNext(k);
    }

    if seed_1 == 0 || seed_2 == 0 {
        seed_1 = 1;
        seed_2 = 2;
    }

    datum_l = GETENTRY(entryvec, seed_1 as c_int);
    datum_r = GETENTRY(entryvec, seed_2 as c_int);

    maxoff = OffsetNumberNext(maxoff);
    costvector = palloc_array::<SPLITCOST>(maxoff as Size);
    j = FirstOffsetNumber;
    while j <= maxoff {
        (*costvector.offset((j as c_int - 1) as isize)).pos = j;
        size_alpha = hemdist(
            GETENTRY(entryvec, seed_1 as c_int),
            GETENTRY(entryvec, j as c_int),
        );
        size_beta = hemdist(
            GETENTRY(entryvec, seed_2 as c_int),
            GETENTRY(entryvec, j as c_int),
        );
        (*costvector.offset((j as c_int - 1) as isize)).cost = abs(size_alpha - size_beta);
        j = OffsetNumberNext(j);
    }
    qsort(
        costvector,
        maxoff as usize,
        size_of::<SPLITCOST>(),
        comparecost,
    );

    k = 0;
    while k < maxoff {
        j = (*costvector.offset(k as isize)).pos;
        if j == seed_1 {
            *left = j;
            left = left.add(1);
            (*v).spl_nleft += 1;
            k = k.wrapping_add(1);
            continue;
        } else if j == seed_2 {
            *right = j;
            right = right.add(1);
            (*v).spl_nright += 1;
            k = k.wrapping_add(1);
            continue;
        }
        size_alpha = hemdist(datum_l, GETENTRY(entryvec, j as c_int));
        size_beta = hemdist(datum_r, GETENTRY(entryvec, j as c_int));

        /* both ints are converted to double for the comparison */
        if (size_alpha as c_double)
            < size_beta as c_double + WISH_F((*v).spl_nleft, (*v).spl_nright, 0.05)
        {
            datum_l |= GETENTRY(entryvec, j as c_int);
            *left = j;
            left = left.add(1);
            (*v).spl_nleft += 1;
        } else {
            datum_r |= GETENTRY(entryvec, j as c_int);
            *right = j;
            right = right.add(1);
            (*v).spl_nright += 1;
        }
        k = k.wrapping_add(1);
    }

    /* *right = *left = FirstOffsetNumber; */
    *left = FirstOffsetNumber;
    *right = *left;
    (*v).spl_ldatum = TSQuerySignGetDatum(datum_l);
    (*v).spl_rdatum = TSQuerySignGetDatum(datum_r);

    PointerGetDatum(v)
}

/*
 * Formerly, gtsquery_consistent was declared in pg_proc.h with arguments
 * that did not match the documented conventions for GiST support functions.
 * We fixed that, but we still need a pg_proc entry with the old signature
 * to support reloading pre-9.6 contrib/tsearch2 opclass declarations.
 * This compatibility function should go away eventually.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsquery_consistent_oldsig(fcinfo: FunctionCallInfo) -> Datum {
    gtsquery_consistent(fcinfo)
}
