/*-------------------------------------------------------------------------
 *
 * multibitmapset.rs
 *	  Lists of Bitmapsets
 *
 * A multibitmapset is useful in situations where members of a set can
 * be identified by two small integers; for example, varno and varattno
 * of a group of Vars within a query.  The implementation is a List of
 * Bitmapsets, so that the empty set can be represented by NIL.  (But,
 * as with Bitmapsets, that's not the only allowed representation.)
 * The zero-based index of a List element is the first identifying value,
 * and the (also zero-based) index of a bit within that Bitmapset is
 * the second identifying value.  There is no expectation that the
 * Bitmapsets should all be the same size.
 *
 * The available operations on multibitmapsets are intended to parallel
 * those on bitmapsets, for example union and intersection.  So far only
 * a small fraction of that has been built out; we'll add more as needed.
 *
 *
 * Copyright (c) 2022-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/nodes/multibitmapset.rs
 *
 * Ported from multibitmapset.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};

use pg_sys::*;

pg_check_decl!(mbms_add_member(_, _, _));
pg_check_decl!(mbms_add_members(_, _));
pg_check_decl!(mbms_int_members(_, _));
pg_check_decl!(mbms_is_member(_, _, _));
pg_check_decl!(mbms_overlap_sets(_, _));

/*
 * mbms_add_member
 *		Add a new member to a multibitmapset.
 *
 * The new member is identified by "listidx", the zero-based index of the
 * List element it should go into, and "bitidx", which specifies the bit
 * number to be set therein.
 *
 * This is like bms_add_member, but for multibitmapsets.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mbms_add_member(
    mut a: *mut List,
    listidx: c_int,
    bitidx: c_int,
) -> *mut List {
    pg_func!(mbms_add_member);
    let mut bms: *mut Bitmapset;
    let lc: *mut ListCell;

    if listidx < 0 || bitidx < 0 {
        elog!(ERROR, "negative multibitmapset member index not allowed");
    }
    /* Add empty elements as needed */
    while list_length(a) <= listidx {
        a = lappend(a, core::ptr::null_mut());
    }
    /* Update the target element */
    lc = list_nth_cell(a, listidx);
    bms = lfirst_node::<Bitmapset>(T_Bitmapset, lc);
    bms = bms_add_member(bms, bitidx);
    *lfirst(lc) = bms as *mut c_void;
    a
}

/*
 * mbms_add_members
 *		Add all members of set b to set a.
 *
 * This is a UNION operation, but the left input is modified in-place.
 *
 * This is like bms_add_members, but for multibitmapsets.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mbms_add_members(mut a: *mut List, b: *const List) -> *mut List {
    let mut lca: *mut ListCell;
    let mut lcb: *mut ListCell;

    /* Add empty elements to a, as needed */
    while list_length(a) < list_length(b) {
        a = lappend(a, core::ptr::null_mut());
    }
    /* forboth will stop at the end of the shorter list, which is fine */
    forboth!(lca, a, lcb, b, {
        let mut bmsa: *mut Bitmapset = lfirst_node::<Bitmapset>(T_Bitmapset, lca);
        let bmsb: *const Bitmapset = lfirst_node::<Bitmapset>(T_Bitmapset, lcb);

        bmsa = bms_add_members(bmsa, bmsb);
        *lfirst(lca) = bmsa as *mut c_void;
    });
    a
}

/*
 * mbms_int_members
 *		Reduce set a to its intersection with set b.
 *
 * This is an INTERSECT operation, but the left input is modified in-place.
 *
 * This is like bms_int_members, but for multibitmapsets.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mbms_int_members(mut a: *mut List, b: *const List) -> *mut List {
    let mut lca: *mut ListCell;
    let mut lcb: *mut ListCell;

    /* Remove any elements of a that are no longer of use */
    a = list_truncate(a, list_length(b));
    /* forboth will stop at the end of the shorter list, which is fine */
    forboth!(lca, a, lcb, b, {
        let mut bmsa: *mut Bitmapset = lfirst_node::<Bitmapset>(T_Bitmapset, lca);
        let bmsb: *const Bitmapset = lfirst_node::<Bitmapset>(T_Bitmapset, lcb);

        bmsa = bms_int_members(bmsa, bmsb);
        *lfirst(lca) = bmsa as *mut c_void;
    });
    a
}

/*
 * mbms_is_member
 *		Is listidx/bitidx a member of A?
 *
 * This is like bms_is_member, but for multibitmapsets.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mbms_is_member(listidx: c_int, bitidx: c_int, a: *const List) -> bool {
    pg_func!(mbms_is_member);
    let bms: *const Bitmapset;

    /* XXX better to just return false for negative indexes? */
    if listidx < 0 || bitidx < 0 {
        elog!(ERROR, "negative multibitmapset member index not allowed");
    }
    if listidx >= list_length(a) {
        return false;
    }
    bms = list_nth_node::<Bitmapset>(T_Bitmapset, a, listidx);
    bms_is_member(bitidx, bms)
}

/*
 * mbms_overlap_sets
 *		Identify the bitmapsets having common members in a and b.
 *
 * The result is a bitmapset of the list indexes of bitmapsets that overlap.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mbms_overlap_sets(a: *const List, b: *const List) -> *mut Bitmapset {
    let mut result: *mut Bitmapset = core::ptr::null_mut();
    let mut lca: *mut ListCell;
    let mut lcb: *mut ListCell;

    /* forboth will stop at the end of the shorter list, which is fine */
    forboth!(lca, a, lcb, b, lca__state, {
        let bmsa: *const Bitmapset = lfirst_node::<Bitmapset>(T_Bitmapset, lca);
        let bmsb: *const Bitmapset = lfirst_node::<Bitmapset>(T_Bitmapset, lcb);

        if bms_overlap(bmsa, bmsb) {
            result = bms_add_member(result, foreach_current_index!(lca__state));
        }
    });
    result
}
