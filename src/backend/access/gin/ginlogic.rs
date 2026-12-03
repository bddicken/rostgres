/*-------------------------------------------------------------------------
 *
 * ginlogic.rs
 *	  routines for performing binary- and ternary-logic consistent checks.
 *
 * A GIN operator class can provide a boolean or ternary consistent
 * function, or both.  This file provides both boolean and ternary
 * interfaces to the rest of the GIN code, even if only one of them is
 * implemented by the opclass.
 *
 * Providing a boolean interface when the opclass implements only the
 * ternary function is straightforward - just call the ternary function
 * with the check-array as is, and map the GIN_TRUE, GIN_FALSE, GIN_MAYBE
 * return codes to TRUE, FALSE and TRUE+recheck, respectively.  Providing
 * a ternary interface when the opclass only implements a boolean function
 * is implemented by calling the boolean function many times, with all the
 * MAYBE arguments set to all combinations of TRUE and FALSE (up to a
 * certain number of MAYBE arguments).
 *
 * (A boolean function is enough to determine if an item matches, but a
 * GIN scan can apply various optimizations if it can determine that an
 * item matches or doesn't match, even if it doesn't know if some of the
 * keys are present or not.  That's what the ternary consistent function
 * is used for.)
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/gin/ginlogic.rs
 *
 * Ported from ginlogic.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;

use pg_sys::*;

pg_check_decl!(ginInitConsistentFunction(_, _));

/*
 * Maximum number of MAYBE inputs that shimTriConsistentFn will try to
 * resolve by calling all combinations.
 */
/* #define MAX_MAYBE_ENTRIES	4 (an int) */
const MAX_MAYBE_ENTRIES: c_int = 4;

/*
 * Dummy consistent functions for an EVERYTHING key.  Just claim it matches.
 */
unsafe extern "C" fn trueConsistentFn(key: GinScanKey) -> bool {
    (*key).recheckCurItem = false;
    true
}
unsafe extern "C" fn trueTriConsistentFn(_key: GinScanKey) -> GinTernaryValue {
    GIN_TRUE as GinTernaryValue
}

/*
 * A helper function for calling a regular, binary logic, consistent function.
 */
unsafe extern "C" fn directBoolConsistentFn(key: GinScanKey) -> bool {
    /*
     * Initialize recheckCurItem in case the consistentFn doesn't know it
     * should set it.  The safe assumption in that case is to force recheck.
     */
    (*key).recheckCurItem = true;

    DatumGetBool(FunctionCall8Coll(
        (*key).consistentFmgrInfo,
        (*key).collation,
        PointerGetDatum((*key).entryRes),
        UInt16GetDatum((*key).strategy),
        (*key).query,
        UInt32GetDatum((*key).nuserentries),
        PointerGetDatum((*key).extra_data),
        PointerGetDatum(&raw mut (*key).recheckCurItem),
        PointerGetDatum((*key).queryValues),
        PointerGetDatum((*key).queryCategories),
    ))
}

/*
 * A helper function for calling a native ternary logic consistent function.
 */
unsafe extern "C" fn directTriConsistentFn(key: GinScanKey) -> GinTernaryValue {
    DatumGetGinTernaryValue(FunctionCall7Coll(
        (*key).triConsistentFmgrInfo,
        (*key).collation,
        PointerGetDatum((*key).entryRes),
        UInt16GetDatum((*key).strategy),
        (*key).query,
        UInt32GetDatum((*key).nuserentries),
        PointerGetDatum((*key).extra_data),
        PointerGetDatum((*key).queryValues),
        PointerGetDatum((*key).queryCategories),
    ))
}

/*
 * This function implements a binary logic consistency check, using a ternary
 * logic consistent function provided by the opclass. GIN_MAYBE return value
 * is interpreted as true with recheck flag.
 */
unsafe extern "C" fn shimBoolConsistentFn(key: GinScanKey) -> bool {
    let result: GinTernaryValue;

    result = DatumGetGinTernaryValue(FunctionCall7Coll(
        (*key).triConsistentFmgrInfo,
        (*key).collation,
        PointerGetDatum((*key).entryRes),
        UInt16GetDatum((*key).strategy),
        (*key).query,
        UInt32GetDatum((*key).nuserentries),
        PointerGetDatum((*key).extra_data),
        PointerGetDatum((*key).queryValues),
        PointerGetDatum((*key).queryCategories),
    ));
    if result as c_int == GIN_MAYBE {
        (*key).recheckCurItem = true;
        true
    } else {
        (*key).recheckCurItem = false;
        /* return result; (a char converted to bool) */
        result != 0
    }
}

/*
 * This function implements a tri-state consistency check, using a boolean
 * consistent function provided by the opclass.
 *
 * Our strategy is to call consistentFn with MAYBE inputs replaced with every
 * combination of TRUE/FALSE. If consistentFn returns the same value for every
 * combination, that's the overall result. Otherwise, return MAYBE. Testing
 * every combination is O(n^2), so this is only feasible for a small number of
 * MAYBE inputs.
 *
 * NB: This function modifies the key->entryRes array.  For now that's okay
 * so long as we restore the entry-time contents before returning.  This may
 * need revisiting if we ever invent multithreaded GIN scans, though.
 */
unsafe extern "C" fn shimTriConsistentFn(key: GinScanKey) -> GinTernaryValue {
    let mut nmaybe: c_int;
    let mut maybeEntries: [c_int; MAX_MAYBE_ENTRIES as usize] = [0; MAX_MAYBE_ENTRIES as usize];
    let mut i: c_int;
    let mut boolResult: bool;
    let mut recheck: bool;
    let mut curResult: GinTernaryValue;
    /* &maybeEntries[0]: every index used below is below nmaybe <= MAX_MAYBE_ENTRIES */
    let me: *mut c_int = (&raw mut maybeEntries).cast::<c_int>();

    /*
     * Count how many MAYBE inputs there are, and store their indexes in
     * maybeEntries. If there are too many MAYBE inputs, it's not feasible to
     * test all combinations, so give up and return MAYBE.
     */
    nmaybe = 0;
    i = 0;
    while (i as uint32) < (*key).nentries {
        if *(*key).entryRes.offset(i as isize) as c_int == GIN_MAYBE {
            if nmaybe >= MAX_MAYBE_ENTRIES {
                return GIN_MAYBE as GinTernaryValue;
            }
            *me.offset(nmaybe as isize) = i;
            nmaybe += 1;
        }
        i += 1;
    }

    /*
     * If none of the inputs were MAYBE, we can just call the consistent
     * function as-is.
     */
    if nmaybe == 0 {
        return directBoolConsistentFn(key) as GinTernaryValue;
    }

    /* First call consistent function with all the maybe-inputs set FALSE */
    i = 0;
    while i < nmaybe {
        *(*key).entryRes.offset(*me.offset(i as isize) as isize) = GIN_FALSE as GinTernaryValue;
        i += 1;
    }
    curResult = directBoolConsistentFn(key) as GinTernaryValue;
    recheck = (*key).recheckCurItem;

    loop {
        /* Twiddle the entries for next combination. */
        i = 0;
        while i < nmaybe {
            let e: *mut GinTernaryValue = (*key).entryRes.offset(*me.offset(i as isize) as isize);

            if *e as c_int == GIN_FALSE {
                *e = GIN_TRUE as GinTernaryValue;
                break;
            } else {
                *e = GIN_FALSE as GinTernaryValue;
            }
            i += 1;
        }
        if i == nmaybe {
            break;
        }

        boolResult = directBoolConsistentFn(key);
        recheck |= (*key).recheckCurItem;

        if curResult as c_int != boolResult as c_int {
            curResult = GIN_MAYBE as GinTernaryValue;
            break;
        }
    }

    /* TRUE with recheck is taken to mean MAYBE */
    if curResult as c_int == GIN_TRUE && recheck {
        curResult = GIN_MAYBE as GinTernaryValue;
    }

    /* We must restore the original state of the entryRes array */
    i = 0;
    while i < nmaybe {
        *(*key).entryRes.offset(*me.offset(i as isize) as isize) = GIN_MAYBE as GinTernaryValue;
        i += 1;
    }

    curResult
}

/*
 * Set up the implementation of the consistent functions for a scan key.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginInitConsistentFunction(ginstate: *mut GinState, key: GinScanKey) {
    if (*key).searchMode == GIN_SEARCH_MODE_EVERYTHING {
        (*key).boolConsistentFn = Some(trueConsistentFn);
        (*key).triConsistentFn = Some(trueTriConsistentFn);
    } else {
        let a: isize = ((*key).attnum as c_int - 1) as isize;

        (*key).consistentFmgrInfo = (&raw mut (*ginstate).consistentFn)
            .cast::<FmgrInfo>()
            .offset(a);
        (*key).triConsistentFmgrInfo = (&raw mut (*ginstate).triConsistentFn)
            .cast::<FmgrInfo>()
            .offset(a);
        (*key).collation = *(&raw const (*ginstate).supportCollation)
            .cast::<Oid>()
            .offset(a);

        if OidIsValid(
            (*(&raw const (*ginstate).consistentFn)
                .cast::<FmgrInfo>()
                .offset(a))
            .fn_oid,
        ) {
            (*key).boolConsistentFn = Some(directBoolConsistentFn);
        } else {
            (*key).boolConsistentFn = Some(shimBoolConsistentFn);
        }

        if OidIsValid(
            (*(&raw const (*ginstate).triConsistentFn)
                .cast::<FmgrInfo>()
                .offset(a))
            .fn_oid,
        ) {
            (*key).triConsistentFn = Some(directTriConsistentFn);
        } else {
            (*key).triConsistentFn = Some(shimTriConsistentFn);
        }
    }
}
