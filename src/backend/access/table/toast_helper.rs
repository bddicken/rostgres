/*-------------------------------------------------------------------------
 *
 * toast_helper.rs
 *	  Helper functions for table AMs implementing compressed or
 *    out-of-line storage of varlena attributes.
 *
 * Copyright (c) 2000-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/access/table/toast_helper.rs
 *
 * Ported from toast_helper.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::ptr::null_mut;

use pg_sys::libc::memcmp;
use pg_sys::*;

pg_check_decl!(toast_tuple_init(_));
pg_check_decl!(toast_tuple_find_biggest_attribute(_, _, _));
pg_check_decl!(toast_tuple_try_compression(_, _));
pg_check_decl!(toast_tuple_externalize(_, _, _));
pg_check_decl!(toast_tuple_cleanup(_));
pg_check_decl!(toast_delete_external(_, _, _, _));

/*
 * Prepare to TOAST a tuple.
 *
 * tupleDesc, toast_values, and toast_isnull are required parameters; they
 * provide the necessary details about the tuple to be toasted.
 *
 * toast_oldvalues and toast_oldisnull should be NULL for a newly-inserted
 * tuple; for an update, they should describe the existing tuple.
 *
 * All of these arrays should have a length equal to tupleDesc->natts.
 *
 * On return, toast_flags and toast_attr will have been initialized.
 * toast_flags is just a single uint8, but toast_attr is a caller-provided
 * array with a length equal to tupleDesc->natts.  The caller need not
 * perform any initialization of the array before calling this function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_tuple_init(ttc: *mut ToastTupleContext) {
    let tupleDesc: TupleDesc = (*(*ttc).ttc_rel).rd_att;
    let numAttrs: c_int = (*tupleDesc).natts;
    let mut i: c_int;

    (*ttc).ttc_flags = 0;

    i = 0;
    while i < numAttrs {
        let att: Form_pg_attribute = TupleDescAttr(tupleDesc, i);
        let old_value: *mut varlena;
        let mut new_value: *mut varlena;
        let attr: *mut ToastAttrInfo = (*ttc).ttc_attr.offset(i as isize);

        (*attr).tai_colflags = 0;
        (*attr).tai_oldexternal = null_mut();
        (*attr).tai_compression = (*att).attcompression;

        if !(*ttc).ttc_oldvalues.is_null() {
            /*
             * For UPDATE get the old and new values of this attribute
             */
            old_value = DatumGetPointer(*(*ttc).ttc_oldvalues.offset(i as isize)) as *mut varlena;
            new_value = DatumGetPointer(*(*ttc).ttc_values.offset(i as isize)) as *mut varlena;

            /*
             * If the old value is stored on disk, check if it has changed so
             * we have to delete it later.
             */
            if (*att).attlen as c_int == -1
                && !*(*ttc).ttc_oldisnull.offset(i as isize)
                && VARATT_IS_EXTERNAL_ONDISK(old_value)
            {
                if *(*ttc).ttc_isnull.offset(i as isize)
                    || !VARATT_IS_EXTERNAL_ONDISK(new_value)
                    || memcmp(
                        old_value as *const c_void,
                        new_value as *const c_void,
                        VARSIZE_EXTERNAL(old_value),
                    ) != 0
                {
                    /*
                     * The old external stored value isn't needed any more
                     * after the update
                     */
                    (*attr).tai_colflags |= TOASTCOL_NEEDS_DELETE_OLD as uint8;
                    (*ttc).ttc_flags |= TOAST_NEEDS_DELETE_OLD as uint8;
                } else {
                    /*
                     * This attribute isn't changed by this update so we reuse
                     * the original reference to the old value in the new
                     * tuple.
                     */
                    (*attr).tai_colflags |= TOASTCOL_IGNORE as uint8;
                    i += 1;
                    continue;
                }
            }
        } else {
            /*
             * For INSERT simply get the new value
             */
            new_value = DatumGetPointer(*(*ttc).ttc_values.offset(i as isize)) as *mut varlena;
        }

        /*
         * Handle NULL attributes
         */
        if *(*ttc).ttc_isnull.offset(i as isize) {
            (*attr).tai_colflags |= TOASTCOL_IGNORE as uint8;
            (*ttc).ttc_flags |= TOAST_HAS_NULLS as uint8;
            i += 1;
            continue;
        }

        /*
         * Now look at varlena attributes
         */
        if (*att).attlen as c_int == -1 {
            /*
             * If the table's attribute says PLAIN always, force it so.
             */
            if (*att).attstorage == TYPSTORAGE_PLAIN as c_char {
                (*attr).tai_colflags |= TOASTCOL_IGNORE as uint8;
            }

            /*
             * We took care of UPDATE above, so any external value we find
             * still in the tuple must be someone else's that we cannot reuse
             * (this includes the case of an out-of-line in-memory datum).
             * Fetch it back (without decompression, unless we are forcing
             * PLAIN storage).  If necessary, we'll push it out as a new
             * external value below.
             */
            if VARATT_IS_EXTERNAL(new_value) {
                (*attr).tai_oldexternal = new_value;
                if (*att).attstorage == TYPSTORAGE_PLAIN as c_char {
                    new_value = detoast_attr(new_value);
                } else {
                    new_value = detoast_external_attr(new_value);
                }
                *(*ttc).ttc_values.offset(i as isize) = PointerGetDatum(new_value);
                (*attr).tai_colflags |= TOASTCOL_NEEDS_FREE as uint8;
                (*ttc).ttc_flags |= (TOAST_NEEDS_CHANGE | TOAST_NEEDS_FREE) as uint8;
            }

            /*
             * Remember the size of this attribute
             */
            (*attr).tai_size = VARSIZE_ANY(new_value) as int32;
        } else {
            /*
             * Not a varlena attribute, plain storage always
             */
            (*attr).tai_colflags |= TOASTCOL_IGNORE as uint8;
        }
        i += 1;
    }
}

/*
 * Find the largest varlena attribute that satisfies certain criteria.
 *
 * The relevant column must not be marked TOASTCOL_IGNORE, and if the
 * for_compression flag is passed as true, it must also not be marked
 * TOASTCOL_INCOMPRESSIBLE.
 *
 * The column must have attstorage EXTERNAL or EXTENDED if check_main is
 * false, and must have attstorage MAIN if check_main is true.
 *
 * The column must have a minimum size of MAXALIGN(TOAST_POINTER_SIZE);
 * if not, no benefit is to be expected by compressing it.
 *
 * The return value is the index of the biggest suitable column, or
 * -1 if there is none.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_tuple_find_biggest_attribute(
    ttc: *mut ToastTupleContext,
    for_compression: bool,
    check_main: bool,
) -> c_int {
    let tupleDesc: TupleDesc = (*(*ttc).ttc_rel).rd_att;
    let numAttrs: c_int = (*tupleDesc).natts;
    let mut biggest_attno: c_int = -1;
    let mut biggest_size: int32 = MAXALIGN(TOAST_POINTER_SIZE) as int32;
    let mut skip_colflags: int32 = TOASTCOL_IGNORE as int32;
    let mut i: c_int;

    if for_compression {
        skip_colflags |= TOASTCOL_INCOMPRESSIBLE as int32;
    }

    i = 0;
    while i < numAttrs {
        let att: Form_pg_attribute = TupleDescAttr(tupleDesc, i);
        let attr: *mut ToastAttrInfo = (*ttc).ttc_attr.offset(i as isize);

        if ((*attr).tai_colflags as int32 & skip_colflags) != 0 {
            i += 1;
            continue;
        }
        if VARATT_IS_EXTERNAL(DatumGetPointer(*(*ttc).ttc_values.offset(i as isize))) {
            i += 1;
            continue; /* can't happen, toast_action would be PLAIN */
        }
        if for_compression
            && VARATT_IS_COMPRESSED(DatumGetPointer(*(*ttc).ttc_values.offset(i as isize)))
        {
            i += 1;
            continue;
        }
        if check_main && (*att).attstorage != TYPSTORAGE_MAIN as c_char {
            i += 1;
            continue;
        }
        if !check_main
            && (*att).attstorage != TYPSTORAGE_EXTENDED as c_char
            && (*att).attstorage != TYPSTORAGE_EXTERNAL as c_char
        {
            i += 1;
            continue;
        }

        if (*attr).tai_size > biggest_size {
            biggest_attno = i;
            biggest_size = (*attr).tai_size;
        }
        i += 1;
    }

    biggest_attno
}

/*
 * Try compression for an attribute.
 *
 * If we find that the attribute is not compressible, mark it so.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_tuple_try_compression(
    ttc: *mut ToastTupleContext,
    attribute: c_int,
) {
    let value: *mut Datum = (*ttc).ttc_values.offset(attribute as isize);
    let new_value: Datum;
    let attr: *mut ToastAttrInfo = (*ttc).ttc_attr.offset(attribute as isize);

    new_value = toast_compress_datum(*value, (*attr).tai_compression);

    if !DatumGetPointer(new_value).is_null() {
        /* successful compression */
        if ((*attr).tai_colflags as c_int & TOASTCOL_NEEDS_FREE as c_int) != 0 {
            pfree(DatumGetPointer(*value));
        }
        *value = new_value;
        (*attr).tai_colflags |= TOASTCOL_NEEDS_FREE as uint8;
        (*attr).tai_size = VARSIZE(DatumGetPointer(*value)) as int32;
        (*ttc).ttc_flags |= (TOAST_NEEDS_CHANGE | TOAST_NEEDS_FREE) as uint8;
    } else {
        /* incompressible, ignore on subsequent compression passes */
        (*attr).tai_colflags |= TOASTCOL_INCOMPRESSIBLE as uint8;
    }
}

/*
 * Move an attribute to external storage.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_tuple_externalize(
    ttc: *mut ToastTupleContext,
    attribute: c_int,
    options: uint32,
) {
    let value: *mut Datum = (*ttc).ttc_values.offset(attribute as isize);
    let old_value: Datum = *value;
    let attr: *mut ToastAttrInfo = (*ttc).ttc_attr.offset(attribute as isize);

    (*attr).tai_colflags |= TOASTCOL_IGNORE as uint8;
    *value = toast_save_datum((*ttc).ttc_rel, old_value, (*attr).tai_oldexternal, options);
    if ((*attr).tai_colflags as c_int & TOASTCOL_NEEDS_FREE as c_int) != 0 {
        pfree(DatumGetPointer(old_value));
    }
    (*attr).tai_colflags |= TOASTCOL_NEEDS_FREE as uint8;
    (*ttc).ttc_flags |= (TOAST_NEEDS_CHANGE | TOAST_NEEDS_FREE) as uint8;
}

/*
 * Perform appropriate cleanup after one tuple has been subjected to TOAST.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_tuple_cleanup(ttc: *mut ToastTupleContext) {
    let tupleDesc: TupleDesc = (*(*ttc).ttc_rel).rd_att;
    let numAttrs: c_int = (*tupleDesc).natts;

    /*
     * Free allocated temp values
     */
    if ((*ttc).ttc_flags as c_int & TOAST_NEEDS_FREE as c_int) != 0 {
        let mut i: c_int;

        i = 0;
        while i < numAttrs {
            let attr: *mut ToastAttrInfo = (*ttc).ttc_attr.offset(i as isize);

            if ((*attr).tai_colflags as c_int & TOASTCOL_NEEDS_FREE as c_int) != 0 {
                pfree(DatumGetPointer(*(*ttc).ttc_values.offset(i as isize)));
            }
            i += 1;
        }
    }

    /*
     * Delete external values from the old tuple
     */
    if ((*ttc).ttc_flags as c_int & TOAST_NEEDS_DELETE_OLD as c_int) != 0 {
        let mut i: c_int;

        i = 0;
        while i < numAttrs {
            let attr: *mut ToastAttrInfo = (*ttc).ttc_attr.offset(i as isize);

            if ((*attr).tai_colflags as c_int & TOASTCOL_NEEDS_DELETE_OLD as c_int) != 0 {
                toast_delete_datum(
                    (*ttc).ttc_rel,
                    *(*ttc).ttc_oldvalues.offset(i as isize),
                    false,
                );
            }
            i += 1;
        }
    }
}

/*
 * Check for external stored attributes and delete them from the secondary
 * relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_delete_external(
    rel: Relation,
    values: *const Datum,
    isnull: *const bool,
    is_speculative: bool,
) {
    let tupleDesc: TupleDesc = (*rel).rd_att;
    let numAttrs: c_int = (*tupleDesc).natts;
    let mut i: c_int;

    i = 0;
    while i < numAttrs {
        if (*TupleDescCompactAttr(tupleDesc, i)).attlen as c_int == -1 {
            let value: Datum = *values.offset(i as isize);

            if *isnull.offset(i as isize) {
                i += 1;
                continue;
            } else if VARATT_IS_EXTERNAL_ONDISK(DatumGetPointer(value)) {
                toast_delete_datum(rel, value, is_speculative);
            }
        }
        i += 1;
    }
}
