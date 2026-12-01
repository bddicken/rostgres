/*-------------------------------------------------------------------------
 *
 * sortsupport.rs
 *	  Support routines for accelerated sorting.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/sort/sortsupport.rs
 *
 * Ported from sortsupport.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_short, c_void};
use core::mem::offset_of;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(PrepareSortSupportComparisonShim(_, _));
pg_check_decl!(PrepareSortSupportFromOrderingOp(_, _));
pg_check_decl!(PrepareSortSupportFromIndexRel(_, _, _));
pg_check_decl!(PrepareSortSupportFromGistIndexRel(_, _));

/* Info needed to use an old-style comparison function as a sort comparator */
#[repr(C)]
struct SortShimExtra {
    flinfo: FmgrInfo,                 /* lookup data for comparison function */
    fcinfo: FunctionCallInfoBaseData, /* reusable callinfo structure */
}

#[inline(always)]
const fn SizeForSortShimExtra(nargs: c_int) -> usize {
    offset_of!(SortShimExtra, fcinfo).wrapping_add(SizeForFunctionCallInfo(nargs))
}

/*
 * Not in the C: the address of extra->fcinfo.args[n], the flexible array
 * member of the FunctionCallInfoBaseData that ends the struct.
 */
#[inline(always)]
unsafe fn shim_arg(extra: *mut SortShimExtra, n: usize) -> *mut NullableDatum {
    (&raw mut (*extra).fcinfo.args)
        .cast::<NullableDatum>()
        .add(n)
}

/*
 * Shim function for calling an old-style comparator
 *
 * This is essentially an inlined version of FunctionCall2Coll(), except
 * we assume that the FunctionCallInfoBaseData was already mostly set up by
 * PrepareSortSupportComparisonShim.
 */
unsafe extern "C" fn comparison_shim(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    pg_func!(comparison_shim);
    let extra: *mut SortShimExtra = (*ssup).ssup_extra as *mut SortShimExtra;
    let result: Datum;

    (*shim_arg(extra, 0)).value = x;
    (*shim_arg(extra, 1)).value = y;

    /* just for paranoia's sake, we reset isnull each time */
    (*extra).fcinfo.isnull = false;

    result = FunctionCallInvoke(&raw mut (*extra).fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*extra).fcinfo.isnull {
        elog!(ERROR, "function %u returned NULL", (*extra).flinfo.fn_oid);
    }

    DatumGetInt32(result)
}

/*
 * Set up a shim function to allow use of an old-style btree comparison
 * function as if it were a sort support comparator.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PrepareSortSupportComparisonShim(cmpFunc: Oid, ssup: SortSupport) {
    let extra: *mut SortShimExtra;

    extra = MemoryContextAlloc((*ssup).ssup_cxt, SizeForSortShimExtra(2)) as *mut SortShimExtra;

    /* Lookup the comparison function */
    fmgr_info_cxt(cmpFunc, &raw mut (*extra).flinfo, (*ssup).ssup_cxt);

    /* We can initialize the callinfo just once and re-use it */
    InitFunctionCallInfoData(
        &raw mut (*extra).fcinfo,
        &raw mut (*extra).flinfo,
        2 as c_short,
        (*ssup).ssup_collation,
        null_mut(),
        null_mut(),
    );
    (*shim_arg(extra, 0)).isnull = false;
    (*shim_arg(extra, 1)).isnull = false;

    (*ssup).ssup_extra = extra as *mut c_void;
    (*ssup).comparator = Some(comparison_shim);
}

/*
 * Look up and call sortsupport function to setup SortSupport comparator;
 * or if no such function exists or it declines to set up the appropriate
 * state, prepare a suitable shim.
 */
unsafe fn FinishSortSupportFunction(opfamily: Oid, opcintype: Oid, ssup: SortSupport) {
    pg_func!(FinishSortSupportFunction);
    let sortSupportFunction: Oid;

    /* Look for a sort support function */
    sortSupportFunction =
        get_opfamily_proc(opfamily, opcintype, opcintype, BTSORTSUPPORT_PROC as int16);
    if OidIsValid(sortSupportFunction) {
        /*
         * The sort support function can provide a comparator, but it can also
         * choose not to so (e.g. based on the selected collation).
         */
        OidFunctionCall1(sortSupportFunction, PointerGetDatum(ssup));
    }

    if (*ssup).comparator.is_none() {
        let sortFunction: Oid;

        sortFunction = get_opfamily_proc(opfamily, opcintype, opcintype, BTORDER_PROC as int16);

        if !OidIsValid(sortFunction) {
            elog!(
                ERROR,
                "missing support function %d(%u,%u) in opfamily %u",
                BTORDER_PROC,
                opcintype,
                opcintype,
                opfamily
            );
        }

        /* We'll use a shim to call the old-style btree comparator */
        PrepareSortSupportComparisonShim(sortFunction, ssup);
    }
}

/*
 * Fill in SortSupport given an ordering operator (btree "<" or ">" operator).
 *
 * Caller must previously have zeroed the SortSupportData structure and then
 * filled in ssup_cxt, ssup_collation, and ssup_nulls_first.  This will fill
 * in ssup_reverse as well as the comparator function pointer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PrepareSortSupportFromOrderingOp(orderingOp: Oid, ssup: SortSupport) {
    pg_func!(PrepareSortSupportFromOrderingOp);
    let mut opfamily: Oid = 0;
    let mut opcintype: Oid = 0;
    let mut cmptype: CompareType = 0;

    Assert!((*ssup).comparator.is_none());

    /* Find the operator in pg_amop */
    if !get_ordering_op_properties(
        orderingOp,
        &raw mut opfamily,
        &raw mut opcintype,
        &raw mut cmptype,
    ) {
        elog!(
            ERROR,
            "operator %u is not a valid ordering operator",
            orderingOp
        );
    }
    (*ssup).ssup_reverse = cmptype == COMPARE_GT;

    FinishSortSupportFunction(opfamily, opcintype, ssup);
}

/*
 * Fill in SortSupport given an index relation and attribute.
 *
 * Caller must previously have zeroed the SortSupportData structure and then
 * filled in ssup_cxt, ssup_attno, ssup_collation, and ssup_nulls_first.  This
 * will fill in ssup_reverse (based on the supplied argument), as well as the
 * comparator function pointer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PrepareSortSupportFromIndexRel(
    indexRel: Relation,
    reverse: bool,
    ssup: SortSupport,
) {
    pg_func!(PrepareSortSupportFromIndexRel);
    let opfamily: Oid = *(*indexRel)
        .rd_opfamily
        .offset(((*ssup).ssup_attno as c_int - 1) as isize);
    let opcintype: Oid = *(*indexRel)
        .rd_opcintype
        .offset(((*ssup).ssup_attno as c_int - 1) as isize);

    Assert!((*ssup).comparator.is_none());

    if !(*(*indexRel).rd_indam).amcanorder {
        elog!(
            ERROR,
            "unexpected non-amcanorder AM: %u",
            (*(*indexRel).rd_rel).relam
        );
    }
    (*ssup).ssup_reverse = reverse;

    FinishSortSupportFunction(opfamily, opcintype, ssup);
}

/*
 * Fill in SortSupport given a GiST index relation
 *
 * Caller must previously have zeroed the SortSupportData structure and then
 * filled in ssup_cxt, ssup_attno, ssup_collation, and ssup_nulls_first.  This
 * will fill in ssup_reverse (always false for GiST index build), as well as
 * the comparator function pointer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PrepareSortSupportFromGistIndexRel(indexRel: Relation, ssup: SortSupport) {
    pg_func!(PrepareSortSupportFromGistIndexRel);
    let opfamily: Oid = *(*indexRel)
        .rd_opfamily
        .offset(((*ssup).ssup_attno as c_int - 1) as isize);
    let opcintype: Oid = *(*indexRel)
        .rd_opcintype
        .offset(((*ssup).ssup_attno as c_int - 1) as isize);
    let sortSupportFunction: Oid;

    Assert!((*ssup).comparator.is_none());

    if (*(*indexRel).rd_rel).relam != GIST_AM_OID as Oid {
        elog!(
            ERROR,
            "unexpected non-gist AM: %u",
            (*(*indexRel).rd_rel).relam
        );
    }
    (*ssup).ssup_reverse = false;

    /*
     * Look up the sort support function. This is simpler than for B-tree
     * indexes because we don't support the old-style btree comparators.
     */
    sortSupportFunction = get_opfamily_proc(
        opfamily,
        opcintype,
        opcintype,
        GIST_SORTSUPPORT_PROC as int16,
    );
    if !OidIsValid(sortSupportFunction) {
        elog!(
            ERROR,
            "missing support function %d(%u,%u) in opfamily %u",
            GIST_SORTSUPPORT_PROC,
            opcintype,
            opcintype,
            opfamily
        );
    }
    OidFunctionCall1(sortSupportFunction, PointerGetDatum(ssup));
}
