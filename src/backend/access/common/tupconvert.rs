/*-------------------------------------------------------------------------
 *
 * tupconvert.rs
 *	  Tuple conversion support.
 *
 * These functions provide conversion between rowtypes that are logically
 * equivalent but might have columns in a different order or different sets of
 * dropped columns.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/common/tupconvert.rs
 *
 * Ported from tupconvert.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(convert_tuples_by_position(_, _, _));
pg_check_decl!(convert_tuples_by_name(_, _));
pg_check_decl!(convert_tuples_by_name_attrmap(_, _, _));
pg_check_decl!(execute_attr_map_tuple(_, _));
pg_check_decl!(execute_attr_map_slot(_, _, _));
pg_check_decl!(execute_attr_map_cols(_, _));
pg_check_decl!(free_conversion_map(_));

/*
 * The conversion setup routines have the following common API:
 *
 * The setup routine checks using attmap.c whether the given source and
 * destination tuple descriptors are logically compatible.  If not, it throws
 * an error.  If so, it returns NULL if they are physically compatible (ie, no
 * conversion is needed), else a TupleConversionMap that can be used by
 * execute_attr_map_tuple or execute_attr_map_slot to perform the conversion.
 *
 * The TupleConversionMap, if needed, is palloc'd in the caller's memory
 * context.  Also, the given tuple descriptors are referenced by the map,
 * so they must survive as long as the map is needed.
 *
 * The caller must supply a suitable primary error message to be used if
 * a compatibility error is thrown.  Recommended coding practice is to use
 * gettext_noop() on this string, so that it is translatable but won't
 * actually be translated unless the error gets thrown.
 *
 *
 * Implementation notes:
 *
 * The key component of a TupleConversionMap is an attrMap[] array with
 * one entry per output column.  This entry contains the 1-based index of
 * the corresponding input column, or zero to force a NULL value (for
 * a dropped output column).  The TupleConversionMap also contains workspace
 * arrays.
 */

/*
 * Set up for tuple conversion, matching input and output columns by
 * position.  (Dropped columns are ignored in both input and output.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn convert_tuples_by_position(
    indesc: TupleDesc,
    outdesc: TupleDesc,
    msg: *const c_char,
) -> *mut TupleConversionMap {
    let map: *mut TupleConversionMap;
    let mut n: c_int;
    let attrMap: *mut AttrMap;

    /* Verify compatibility and prepare attribute-number map */
    attrMap = build_attrmap_by_position(indesc, outdesc, msg);

    if attrMap.is_null() {
        /* runtime conversion is not needed */
        return null_mut();
    }

    /* Prepare the map structure */
    map = palloc_object::<TupleConversionMap>();
    (*map).indesc = indesc;
    (*map).outdesc = outdesc;
    (*map).attrMap = attrMap;
    /* preallocate workspace for Datum arrays */
    /* natts + 1: natts is at most MaxTupleAttributeNumber */
    n = (*outdesc).natts + 1; /* +1 for NULL */
    (*map).outvalues = palloc_array::<Datum>(n as Size);
    (*map).outisnull = palloc_array::<bool>(n as Size);
    n = (*indesc).natts + 1; /* +1 for NULL */
    (*map).invalues = palloc_array::<Datum>(n as Size);
    (*map).inisnull = palloc_array::<bool>(n as Size);
    *(*map).invalues.offset(0) = 0 as Datum; /* set up the NULL entry */
    *(*map).inisnull.offset(0) = true;

    map
}

/*
 * Set up for tuple conversion, matching input and output columns by name.
 * (Dropped columns are ignored in both input and output.)	This is intended
 * for use when the rowtypes are related by inheritance, so we expect an exact
 * match of both type and typmod.  The error messages will be a bit unhelpful
 * unless both rowtypes are named composite types.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn convert_tuples_by_name(
    indesc: TupleDesc,
    outdesc: TupleDesc,
) -> *mut TupleConversionMap {
    let attrMap: *mut AttrMap;

    /* Verify compatibility and prepare attribute-number map */
    attrMap = build_attrmap_by_name_if_req(indesc, outdesc, false);

    if attrMap.is_null() {
        /* runtime conversion is not needed */
        return null_mut();
    }

    convert_tuples_by_name_attrmap(indesc, outdesc, attrMap)
}

/*
 * Set up tuple conversion for input and output TupleDescs using the given
 * AttrMap.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn convert_tuples_by_name_attrmap(
    indesc: TupleDesc,
    outdesc: TupleDesc,
    attrMap: *mut AttrMap,
) -> *mut TupleConversionMap {
    let mut n: c_int = (*outdesc).natts;
    let map: *mut TupleConversionMap;

    Assert!(!attrMap.is_null());

    /* Prepare the map structure */
    map = palloc_object::<TupleConversionMap>();
    (*map).indesc = indesc;
    (*map).outdesc = outdesc;
    (*map).attrMap = attrMap;
    /* preallocate workspace for Datum arrays */
    (*map).outvalues = palloc_array::<Datum>(n as Size);
    (*map).outisnull = palloc_array::<bool>(n as Size);
    /* natts + 1: natts is at most MaxTupleAttributeNumber */
    n = (*indesc).natts + 1; /* +1 for NULL */
    (*map).invalues = palloc_array::<Datum>(n as Size);
    (*map).inisnull = palloc_array::<bool>(n as Size);
    *(*map).invalues.offset(0) = 0 as Datum; /* set up the NULL entry */
    *(*map).inisnull.offset(0) = true;

    map
}

/*
 * Perform conversion of a tuple according to the map.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn execute_attr_map_tuple(
    tuple: HeapTuple,
    map: *mut TupleConversionMap,
) -> HeapTuple {
    let attrMap: *mut AttrMap = (*map).attrMap;
    let invalues: *mut Datum = (*map).invalues;
    let inisnull: *mut bool = (*map).inisnull;
    let outvalues: *mut Datum = (*map).outvalues;
    let outisnull: *mut bool = (*map).outisnull;
    let mut i: c_int;

    /*
     * Extract all the values of the old tuple, offsetting the arrays so that
     * invalues[0] is left NULL and invalues[1] is the first source attribute;
     * this exactly matches the numbering convention in attrMap.
     */
    heap_deform_tuple(tuple, (*map).indesc, invalues.offset(1), inisnull.offset(1));

    /*
     * Transpose into proper fields of the new tuple.
     */
    Assert!((*attrMap).maplen == (*(*map).outdesc).natts);
    i = 0;
    while i < (*attrMap).maplen {
        let j: c_int = *(*attrMap).attnums.offset(i as isize) as c_int;

        *outvalues.offset(i as isize) = *invalues.offset(j as isize);
        *outisnull.offset(i as isize) = *inisnull.offset(j as isize);
        i += 1;
    }

    /*
     * Now form the new tuple.
     */
    heap_form_tuple((*map).outdesc, outvalues, outisnull)
}

/*
 * Perform conversion of a tuple slot according to the map.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn execute_attr_map_slot(
    attrMap: *mut AttrMap,
    in_slot: *mut TupleTableSlot,
    out_slot: *mut TupleTableSlot,
) -> *mut TupleTableSlot {
    let invalues: *mut Datum;
    let inisnull: *mut bool;
    let outvalues: *mut Datum;
    let outisnull: *mut bool;
    let outnatts: c_int;
    let mut i: c_int;

    /* Sanity checks */
    Assert!(
        !(*in_slot).tts_tupleDescriptor.is_null() && !(*out_slot).tts_tupleDescriptor.is_null()
    );
    Assert!(!(*in_slot).tts_values.is_null() && !(*out_slot).tts_values.is_null());

    outnatts = (*(*out_slot).tts_tupleDescriptor).natts;

    /* Extract all the values of the in slot. */
    slot_getallattrs(in_slot);

    /* Before doing the mapping, clear any old contents from the out slot */
    ExecClearTuple(out_slot);

    invalues = (*in_slot).tts_values;
    inisnull = (*in_slot).tts_isnull;
    outvalues = (*out_slot).tts_values;
    outisnull = (*out_slot).tts_isnull;

    /* Transpose into proper fields of the out slot. */
    i = 0;
    while i < outnatts {
        /* an AttrNumber promoted to int: the subtraction cannot overflow */
        let j: c_int = *(*attrMap).attnums.offset(i as isize) as c_int - 1;

        /* attrMap->attnums[i] == 0 means it's a NULL datum. */
        if j == -1 {
            *outvalues.offset(i as isize) = 0 as Datum;
            *outisnull.offset(i as isize) = true;
        } else {
            *outvalues.offset(i as isize) = *invalues.offset(j as isize);
            *outisnull.offset(i as isize) = *inisnull.offset(j as isize);
        }
        i += 1;
    }

    ExecStoreVirtualTuple(out_slot);

    out_slot
}

/*
 * Perform conversion of bitmap of columns according to the map.
 *
 * The input and output bitmaps are offset by
 * FirstLowInvalidHeapAttributeNumber to accommodate system cols, like the
 * column-bitmaps in RangeTblEntry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn execute_attr_map_cols(
    attrMap: *mut AttrMap,
    in_cols: *mut Bitmapset,
) -> *mut Bitmapset {
    let mut out_cols: *mut Bitmapset;
    let mut out_attnum: c_int;

    /* fast path for the common trivial case */
    if in_cols.is_null() {
        return null_mut();
    }

    /*
     * For each output column, check which input column it corresponds to.
     */
    out_cols = null_mut();

    out_attnum = FirstLowInvalidHeapAttributeNumber;
    while out_attnum <= (*attrMap).maplen {
        let in_attnum: c_int;

        if out_attnum < 0 {
            /* System column. No mapping. */
            in_attnum = out_attnum;
        } else if out_attnum == 0 {
            out_attnum += 1;
            continue;
        } else {
            /* normal user column */
            in_attnum = *(*attrMap).attnums.offset((out_attnum - 1) as isize) as c_int;

            if in_attnum == 0 {
                out_attnum += 1;
                continue;
            }
        }

        /*
         * in_attnum is an AttrNumber or a loop value from -7, and out_attnum
         * at most maplen: neither subtraction can overflow an int.
         */
        if bms_is_member(in_attnum - FirstLowInvalidHeapAttributeNumber, in_cols) {
            out_cols = bms_add_member(out_cols, out_attnum - FirstLowInvalidHeapAttributeNumber);
        }
        out_attnum += 1;
    }

    out_cols
}

/*
 * Free a TupleConversionMap structure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_conversion_map(map: *mut TupleConversionMap) {
    /* indesc and outdesc are not ours to free */
    free_attrmap((*map).attrMap);
    pfree((*map).invalues as *mut c_void);
    pfree((*map).inisnull as *mut c_void);
    pfree((*map).outvalues as *mut c_void);
    pfree((*map).outisnull as *mut c_void);
    pfree(map as *mut c_void);
}
