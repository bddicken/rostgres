/*-------------------------------------------------------------------------
 *
 * execJunk.rs
 *	  Junk attribute support stuff....
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/execJunk.rs
 *
 * Ported from execJunk.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(ExecInitJunkFilter(_, _));
pg_check_decl!(ExecInitJunkFilterConversion(_, _, _));
pg_check_decl!(ExecFindJunkAttribute(_, _));
pg_check_decl!(ExecFindJunkAttributeInTlist(_, _));
pg_check_decl!(ExecFilterJunk(_, _));

/*-------------------------------------------------------------------------
 *		XXX this stuff should be rewritten to take advantage
 *			of ExecProject() and the ProjectionInfo node.
 *			-cim 6/3/91
 *
 * An attribute of a tuple living inside the executor, can be
 * either a normal attribute or a "junk" attribute. "junk" attributes
 * never make it out of the executor, i.e. they are never printed,
 * returned or stored on disk. Their only purpose in life is to
 * store some information useful only to the executor, mainly the values
 * of system attributes like "ctid", or sort key columns that are not to
 * be output.
 *
 * The general idea is the following: A target list consists of a list of
 * TargetEntry nodes containing expressions. Each TargetEntry has a field
 * called 'resjunk'. If the value of this field is true then the
 * corresponding attribute is a "junk" attribute.
 *
 * When we initialize a plan we call ExecInitJunkFilter to create a filter.
 *
 * We then execute the plan, treating the resjunk attributes like any others.
 *
 * Finally, when at the top level we get back a tuple, we can call
 * ExecFindJunkAttribute/ExecGetJunkAttribute to retrieve the values of the
 * junk attributes we are interested in, and ExecFilterJunk to remove all the
 * junk attributes from a tuple.  This new "clean" tuple is then printed,
 * inserted, or updated.
 *
 *-------------------------------------------------------------------------
 */

/*
 * ExecInitJunkFilter
 *
 * Initialize the Junk filter.
 *
 * The source targetlist is passed in.  The output tuple descriptor is
 * built from the non-junk tlist entries.
 * An optional resultSlot can be passed as well; otherwise, we create one.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitJunkFilter(
    targetList: *mut List,
    mut slot: *mut TupleTableSlot,
) -> *mut JunkFilter {
    let junkfilter: *mut JunkFilter;
    let cleanTupType: TupleDesc;
    let cleanLength: c_int;
    let cleanMap: *mut AttrNumber;

    /*
     * Compute the tuple descriptor for the cleaned tuple.
     */
    cleanTupType = ExecCleanTypeFromTL(targetList);

    /*
     * Use the given slot, or make a new slot if we weren't given one.
     */
    if !slot.is_null() {
        ExecSetSlotDescriptor(slot, cleanTupType);
    } else {
        slot = MakeSingleTupleTableSlot(cleanTupType, &raw const TTSOpsVirtual);
    }

    /*
     * Now calculate the mapping between the original tuple's attributes and
     * the "clean" tuple's attributes.
     *
     * The "map" is an array of "cleanLength" attribute numbers, i.e. one
     * entry for every attribute of the "clean" tuple. The value of this entry
     * is the attribute number of the corresponding attribute of the
     * "original" tuple.  (Zero indicates a NULL output attribute, but we do
     * not use that feature in this routine.)
     */
    cleanLength = (*cleanTupType).natts;
    if cleanLength > 0 {
        let mut cleanResno: AttrNumber;
        let mut t: *mut ListCell;

        cleanMap =
            palloc((cleanLength as usize).wrapping_mul(size_of::<AttrNumber>())) as *mut AttrNumber;
        cleanResno = 0;
        foreach!(t, targetList, {
            let tle: *mut TargetEntry = *lfirst(t) as *mut TargetEntry;

            if !(*tle).resjunk {
                *cleanMap.offset(cleanResno as isize) = (*tle).resno;
                cleanResno += 1;
            }
        });
        Assert!(cleanResno as c_int == cleanLength);
    } else {
        cleanMap = null_mut();
    }

    /*
     * Finally create and initialize the JunkFilter struct.
     */
    junkfilter = makeNode::<JunkFilter>(T_JunkFilter);

    (*junkfilter).jf_targetList = targetList;
    (*junkfilter).jf_cleanTupType = cleanTupType;
    (*junkfilter).jf_cleanMap = cleanMap;
    (*junkfilter).jf_resultSlot = slot;

    junkfilter
}

/*
 * ExecInitJunkFilterConversion
 *
 * Initialize a JunkFilter for rowtype conversions.
 *
 * Here, we are given the target "clean" tuple descriptor rather than
 * inferring it from the targetlist.  The target descriptor can contain
 * deleted columns.  It is assumed that the caller has checked that the
 * non-deleted columns match up with the non-junk columns of the targetlist.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitJunkFilterConversion(
    targetList: *mut List,
    cleanTupType: TupleDesc,
    mut slot: *mut TupleTableSlot,
) -> *mut JunkFilter {
    let junkfilter: *mut JunkFilter;
    let cleanLength: c_int;
    let cleanMap: *mut AttrNumber;
    let mut t: *mut ListCell;
    let mut i: c_int;

    /*
     * Use the given slot, or make a new slot if we weren't given one.
     */
    if !slot.is_null() {
        ExecSetSlotDescriptor(slot, cleanTupType);
    } else {
        slot = MakeSingleTupleTableSlot(cleanTupType, &raw const TTSOpsVirtual);
    }

    /*
     * Calculate the mapping between the original tuple's attributes and the
     * "clean" tuple's attributes.
     *
     * The "map" is an array of "cleanLength" attribute numbers, i.e. one
     * entry for every attribute of the "clean" tuple. The value of this entry
     * is the attribute number of the corresponding attribute of the
     * "original" tuple.  We store zero for any deleted attributes, marking
     * that a NULL is needed in the output tuple.
     */
    cleanLength = (*cleanTupType).natts;
    if cleanLength > 0 {
        cleanMap = palloc0((cleanLength as usize).wrapping_mul(size_of::<AttrNumber>()))
            as *mut AttrNumber;
        t = list_head(targetList);
        i = 0;
        while i < cleanLength {
            if CompactAttribute::attisdropped_raw(TupleDescCompactAttr(cleanTupType, i)) {
                i += 1;
                continue; /* map entry is already zero */
            }
            loop {
                let tle: *mut TargetEntry = *lfirst(t) as *mut TargetEntry;

                t = lnext(targetList, t);
                if !(*tle).resjunk {
                    *cleanMap.offset(i as isize) = (*tle).resno;
                    break;
                }
            }
            i += 1;
        }
    } else {
        cleanMap = null_mut();
    }

    /*
     * Finally create and initialize the JunkFilter struct.
     */
    junkfilter = makeNode::<JunkFilter>(T_JunkFilter);

    (*junkfilter).jf_targetList = targetList;
    (*junkfilter).jf_cleanTupType = cleanTupType;
    (*junkfilter).jf_cleanMap = cleanMap;
    (*junkfilter).jf_resultSlot = slot;

    junkfilter
}

/*
 * ExecFindJunkAttribute
 *
 * Locate the specified junk attribute in the junk filter's targetlist,
 * and return its resno.  Returns InvalidAttrNumber if not found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecFindJunkAttribute(
    junkfilter: *mut JunkFilter,
    attrName: *const c_char,
) -> AttrNumber {
    ExecFindJunkAttributeInTlist((*junkfilter).jf_targetList, attrName)
}

/*
 * ExecFindJunkAttributeInTlist
 *
 * Find a junk attribute given a subplan's targetlist (not necessarily
 * part of a JunkFilter).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecFindJunkAttributeInTlist(
    targetlist: *mut List,
    attrName: *const c_char,
) -> AttrNumber {
    let mut t: *mut ListCell;

    foreach!(t, targetlist, {
        let tle: *mut TargetEntry = *lfirst(t) as *mut TargetEntry;

        if (*tle).resjunk && !(*tle).resname.is_null() && (strcmp((*tle).resname, attrName) == 0) {
            /* We found it ! */
            return (*tle).resno;
        }
    });

    InvalidAttrNumber as AttrNumber
}

/*
 * ExecFilterJunk
 *
 * Construct and return a slot with all the junk attributes removed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecFilterJunk(
    junkfilter: *mut JunkFilter,
    slot: *mut TupleTableSlot,
) -> *mut TupleTableSlot {
    let resultSlot: *mut TupleTableSlot;
    let cleanMap: *mut AttrNumber;
    let cleanTupType: TupleDesc;
    let cleanLength: c_int;
    let mut i: c_int;
    let values: *mut Datum;
    let isnull: *mut bool;
    let old_values: *mut Datum;
    let old_isnull: *mut bool;

    /*
     * Extract all the values of the old tuple.
     */
    slot_getallattrs(slot);
    old_values = (*slot).tts_values;
    old_isnull = (*slot).tts_isnull;

    /*
     * get info from the junk filter
     */
    cleanTupType = (*junkfilter).jf_cleanTupType;
    cleanLength = (*cleanTupType).natts;
    cleanMap = (*junkfilter).jf_cleanMap;
    resultSlot = (*junkfilter).jf_resultSlot;

    /*
     * Prepare to build a virtual result tuple.
     */
    ExecClearTuple(resultSlot);
    values = (*resultSlot).tts_values;
    isnull = (*resultSlot).tts_isnull;

    /*
     * Transpose data into proper fields of the new tuple.
     */
    i = 0;
    while i < cleanLength {
        let j: c_int = *cleanMap.offset(i as isize) as c_int;

        if j == 0 {
            *values.offset(i as isize) = 0 as Datum;
            *isnull.offset(i as isize) = true;
        } else {
            *values.offset(i as isize) = *old_values.offset((j - 1) as isize);
            *isnull.offset(i as isize) = *old_isnull.offset((j - 1) as isize);
        }
        i += 1;
    }

    /*
     * And return the virtual tuple.
     */
    ExecStoreVirtualTuple(resultSlot)
}
