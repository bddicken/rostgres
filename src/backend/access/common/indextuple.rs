/*-------------------------------------------------------------------------
 *
 * indextuple.rs
 *	   This file contains index tuple accessor and mutator routines,
 *	   as well as various tuple utilities.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/common/indextuple.rs
 *
 * Ported from indextuple.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_ushort, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(index_form_tuple(_, _, _));
pg_check_decl!(index_form_tuple_context(_, _, _, _));
pg_check_decl!(nocache_index_getattr(_, _, _));
pg_check_decl!(index_deform_tuple(_, _, _, _));
pg_check_decl!(index_deform_tuple_internal(_, _, _, _, _, _));
pg_check_decl!(CopyIndexTuple(_));
pg_check_decl!(index_truncate_tuple(_, _, _));

/*
 * This enables de-toasting of index entries.  Needed until VACUUM is
 * smart enough to rebuild indexes from scratch.
 *
 * #define TOAST_INDEX_HACK
 *
 * The C defines it unconditionally; the port is the code under it.
 */

/* ----------------------------------------------------------------
 *				  index_ tuple interface routines
 * ----------------------------------------------------------------
 */

/* ----------------
 *		index_form_tuple
 *
 *		As index_form_tuple_context, but allocates the returned tuple in the
 *		CurrentMemoryContext.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_form_tuple(
    tupleDescriptor: TupleDesc,
    values: *const Datum,
    isnull: *const bool,
) -> IndexTuple {
    index_form_tuple_context(tupleDescriptor, values, isnull, CurrentMemoryContext)
}

/* ----------------
 *		index_form_tuple_context
 *
 *		This shouldn't leak any memory; otherwise, callers such as
 *		tuplesort_putindextuplevalues() will be very unhappy.
 *
 *		This shouldn't perform external table access provided caller
 *		does not pass values that are stored EXTERNAL.
 *
 *		Allocates returned tuple in provided 'context'.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_form_tuple_context(
    tupleDescriptor: TupleDesc,
    values: *const Datum,
    isnull: *const bool,
    context: MemoryContext,
) -> IndexTuple {
    pg_func!(index_form_tuple_context);
    let tp: *mut c_char; /* tuple pointer */
    let tuple: IndexTuple; /* return tuple */
    let mut size: Size;
    let data_size: Size;
    let hoff: Size;
    let mut i: c_int;
    let mut infomask: c_ushort = 0;
    let mut hasnull: bool = false;
    let mut tupmask: uint16 = 0;
    let numberOfAttributes: c_int = (*tupleDescriptor).natts;

    /* #ifdef TOAST_INDEX_HACK */
    let mut untoasted_values: [Datum; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut untoasted_free: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize];
    /* #endif */
    let untoasted_values_p: *mut Datum = untoasted_values.as_mut_ptr();
    let untoasted_free_p: *mut bool = untoasted_free.as_mut_ptr();

    if numberOfAttributes > INDEX_MAX_KEYS {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_COLUMNS),
            errmsg!(
                "number of index columns (%d) exceeds limit (%d)",
                numberOfAttributes,
                INDEX_MAX_KEYS
            )
        );
    }

    /* #ifdef TOAST_INDEX_HACK */
    /*
     * From here on i < numberOfAttributes <= INDEX_MAX_KEYS, so the two
     * arrays are reached through their element pointers, as in the C.
     */
    i = 0;
    while i < numberOfAttributes {
        let att: Form_pg_attribute = TupleDescAttr(tupleDescriptor, i);

        *untoasted_values_p.offset(i as isize) = *values.offset(i as isize);
        *untoasted_free_p.offset(i as isize) = false;

        /* Do nothing if value is NULL or not of varlena type */
        if *isnull.offset(i as isize) || (*att).attlen != -1 {
            i += 1;
            continue;
        }

        /*
         * If value is stored EXTERNAL, must fetch it so we are not depending
         * on outside storage.  This should be improved someday.
         */
        if VARATT_IS_EXTERNAL(DatumGetPointer(*values.offset(i as isize))) {
            *untoasted_values_p.offset(i as isize) = PointerGetDatum(detoast_external_attr(
                DatumGetPointer(*values.offset(i as isize)) as *mut varlena,
            ));
            *untoasted_free_p.offset(i as isize) = true;
        }

        /*
         * If value is above size target, and is of a compressible datatype,
         * try to compress it in-line.
         */
        if !VARATT_IS_EXTENDED(DatumGetPointer(*untoasted_values_p.offset(i as isize)))
            && VARSIZE(DatumGetPointer(*untoasted_values_p.offset(i as isize))) > TOAST_INDEX_TARGET
            && ((*att).attstorage as c_int == TYPSTORAGE_EXTENDED as c_int
                || (*att).attstorage as c_int == TYPSTORAGE_MAIN as c_int)
        {
            let cvalue: Datum;

            cvalue = toast_compress_datum(
                *untoasted_values_p.offset(i as isize),
                (*att).attcompression,
            );

            if !DatumGetPointer(cvalue).is_null() {
                /* successful compression */
                if *untoasted_free_p.offset(i as isize) {
                    pfree(DatumGetPointer(*untoasted_values_p.offset(i as isize)));
                }
                *untoasted_values_p.offset(i as isize) = cvalue;
                *untoasted_free_p.offset(i as isize) = true;
            }
        }
        i += 1;
    }
    /* #endif */

    i = 0;
    while i < numberOfAttributes {
        if *isnull.offset(i as isize) {
            hasnull = true;
            break;
        }
        i += 1;
    }

    if hasnull {
        infomask = (infomask as c_int | INDEX_NULL_MASK) as c_ushort;
    }

    hoff = IndexInfoFindDataOffset(infomask);
    /* #ifdef TOAST_INDEX_HACK */
    data_size = heap_compute_data_size(tupleDescriptor, untoasted_values_p, isnull);
    /* #endif */
    size = hoff.wrapping_add(data_size);
    size = MAXALIGN(size); /* be conservative */

    tp = MemoryContextAllocZero(context, size) as *mut c_char;
    tuple = tp as IndexTuple;

    heap_fill_tuple(
        tupleDescriptor,
        /* #ifdef TOAST_INDEX_HACK */
        untoasted_values_p,
        /* #endif */
        isnull,
        tp.wrapping_add(hoff),
        data_size,
        &raw mut tupmask,
        if hasnull {
            (tp as *mut uint8).wrapping_add(size_of::<IndexTupleData>())
        } else {
            null_mut()
        },
    );

    /* #ifdef TOAST_INDEX_HACK */
    i = 0;
    while i < numberOfAttributes {
        if *untoasted_free_p.offset(i as isize) {
            pfree(DatumGetPointer(*untoasted_values_p.offset(i as isize)));
        }
        i += 1;
    }
    /* #endif */

    /*
     * We do this because heap_fill_tuple wants to initialize a "tupmask"
     * which is used for HeapTuples, but we want an indextuple infomask. The
     * only relevant info is the "has variable attributes" field. We have
     * already set the hasnull bit above.
     */
    if (tupmask as c_int & HEAP_HASVARWIDTH) != 0 {
        infomask = (infomask as c_int | INDEX_VAR_MASK) as c_ushort;
    }

    /* Also assert we got rid of external attributes */
    /* #ifdef TOAST_INDEX_HACK */
    Assert!((tupmask as c_int & HEAP_HASEXTERNAL) == 0);
    /* #endif */

    /*
     * Here we make sure that the size will fit in the field reserved for it
     * in t_info.
     */
    if (size & INDEX_SIZE_MASK as Size) != size {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "index row requires %zu bytes, maximum size is %zu",
                size,
                INDEX_SIZE_MASK as Size
            )
        );
    }

    infomask = (infomask as Size | size) as c_ushort;

    /*
     * initialize metadata
     */
    (*tuple).t_info = infomask;
    tuple
}

/* ----------------
 *		nocache_index_getattr
 *
 *		This gets called from index_getattr() macro, and only in cases
 *		where we can't use attcacheoff and the value is not null.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nocache_index_getattr(
    tup: IndexTuple,
    mut attnum: c_int,
    tupleDesc: TupleDesc,
) -> Datum {
    let mut cattr: *mut CompactAttribute;
    let tp: *mut c_char; /* ptr to data part of tuple */
    let mut bp: *mut uint8 = null_mut(); /* ptr to null bitmap in tuple */
    let data_off: c_int; /* tuple data offset */
    let mut off: c_int; /* current offset within data */
    let startAttr: c_int;
    let firstNullAttr: c_int;
    let hasnulls: bool = IndexTupleHasNulls(tup);
    let mut i: c_int;

    /* Did someone forget to call TupleDescFinalize()? */
    Assert!((*tupleDesc).firstNonCachedOffsetAttr >= 0);

    attnum = attnum.wrapping_sub(1);

    data_off = IndexInfoFindDataOffset((*tup).t_info) as c_int;
    tp = (tup as *mut c_char).wrapping_offset(data_off as isize);

    /*
     * To minimize the number of attributes we need to look at, start walking
     * the tuple at the attribute with the highest attcacheoff prior to attnum
     * or the first NULL attribute prior to attnum, whichever comes first.
     */
    if hasnulls {
        bp = (tup as *mut c_char).wrapping_add(size_of::<IndexTupleData>()) as *mut uint8;
        firstNullAttr = first_null_attr(bp, attnum);
    } else {
        firstNullAttr = attnum;
    }

    if (*tupleDesc).firstNonCachedOffsetAttr > 0 && firstNullAttr > 0 {
        /*
         * Try to start with the highest attribute with an attcacheoff that's
         * prior to the one we're looking for, or with the attribute prior to
         * the first NULL attribute, if there is one.
         */
        startAttr = Min((*tupleDesc).firstNonCachedOffsetAttr - 1, firstNullAttr - 1);
        off = (*TupleDescCompactAttr(tupleDesc, startAttr)).attcacheoff as c_int;
    } else {
        /* Otherwise, start at the beginning... */
        startAttr = 0;
        off = 0;
    }

    /*
     * Calculate 'off' up to the first NULL attr.  We use two cheaper loops
     * when the tuple has no variable-width columns.  When variable-width
     * columns exists, we use att_addlength_pointer() to move the offset
     * beyond the current attribute.
     */
    if IndexTupleHasVarwidths(tup) {
        /* Calculate the offset up until the first NULL */
        i = startAttr;
        while i < firstNullAttr {
            cattr = TupleDescCompactAttr(tupleDesc, i);

            off = att_pointer_alignby(
                off as usize,
                (*cattr).attalignby as usize,
                (*cattr).attlen as c_int,
                tp.wrapping_offset(off as isize),
            ) as c_int;
            off = att_addlength_pointer(
                off as Size,
                (*cattr).attlen as c_int,
                tp.wrapping_offset(off as isize),
            ) as c_int;
            i += 1;
        }

        /* Calculate the offset for any remaining columns. */
        while i < attnum {
            Assert!(hasnulls);

            if att_isnull(i, bp) {
                i += 1;
                continue;
            }

            cattr = TupleDescCompactAttr(tupleDesc, i);

            off = att_pointer_alignby(
                off as usize,
                (*cattr).attalignby as usize,
                (*cattr).attlen as c_int,
                tp.wrapping_offset(off as isize),
            ) as c_int;
            off = att_addlength_pointer(
                off as Size,
                (*cattr).attlen as c_int,
                tp.wrapping_offset(off as isize),
            ) as c_int;
            i += 1;
        }
    } else {
        /* Handle tuples with only fixed-width attributes */

        /* Calculate the offset up until the first NULL */
        i = startAttr;
        while i < firstNullAttr {
            cattr = TupleDescCompactAttr(tupleDesc, i);

            Assert!((*cattr).attlen > 0);
            off = att_nominal_alignby(off as usize, (*cattr).attalignby as usize) as c_int;
            off = off.wrapping_add((*cattr).attlen as c_int);
            i += 1;
        }

        /* Calculate the offset for any remaining columns. */
        while i < attnum {
            Assert!(hasnulls);

            if att_isnull(i, bp) {
                i += 1;
                continue;
            }

            cattr = TupleDescCompactAttr(tupleDesc, i);

            Assert!((*cattr).attlen > 0);
            off = att_nominal_alignby(off as usize, (*cattr).attalignby as usize) as c_int;
            off = off.wrapping_add((*cattr).attlen as c_int);
            i += 1;
        }
    }

    cattr = TupleDescCompactAttr(tupleDesc, attnum);
    off = att_pointer_alignby(
        off as usize,
        (*cattr).attalignby as usize,
        (*cattr).attlen as c_int,
        tp.wrapping_offset(off as isize),
    ) as c_int;
    fetchatt(cattr, tp.wrapping_offset(off as isize))
}

/*
 * Convert an index tuple into Datum/isnull arrays.
 *
 * The caller must allocate sufficient storage for the output arrays.
 * (INDEX_MAX_KEYS entries should be enough.)
 *
 * This is nearly the same as heap_deform_tuple(), but for IndexTuples.
 * One difference is that the tuple should never have any missing columns.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_deform_tuple(
    tup: IndexTuple,
    tupleDescriptor: TupleDesc,
    values: *mut Datum,
    isnull: *mut bool,
) {
    let tp: *mut c_char; /* ptr to tuple data */
    let bp: *mut uint8; /* ptr to null bitmap in tuple */

    /* XXX "knows" t_bits are just after fixed tuple header! */
    bp = (tup as *mut c_char).wrapping_add(size_of::<IndexTupleData>()) as *mut uint8;

    tp = (tup as *mut c_char).wrapping_add(IndexInfoFindDataOffset((*tup).t_info));

    /* PERF: see index_deform_tuple_fast */
    if index_deform_tuple_fast(
        tupleDescriptor,
        values,
        isnull,
        tp,
        IndexTupleHasNulls(tup) as c_int,
    ) {
        return;
    }

    index_deform_tuple_slow(
        tupleDescriptor,
        values,
        isnull,
        tp,
        bp,
        IndexTupleHasNulls(tup) as c_int,
    );
}

/*
 * PERF: the case of index_deform_tuple_internal in which the tuple has no
 * NULLs and every attribute has a cached offset (all fixed width, as in an
 * index on integer columns).  19.0 handles it in the first loop of the
 * function, which then runs to the end and finds nothing left to do (attnum
 * == natts == firstNullAttr); this is that loop alone, small enough to be
 * inlined into callers without the register saves the whole function needs.
 * Returns false, having done nothing, in every other case.
 */
#[inline(always)]
unsafe fn index_deform_tuple_fast(
    tupleDescriptor: TupleDesc,
    values: *mut Datum,
    isnull: *mut bool,
    tp: *mut c_char,
    hasnulls: c_int,
) -> bool {
    let natts: c_int = (*tupleDescriptor).natts;
    let cattrs: *const CompactAttribute =
        (&raw const (*tupleDescriptor).compact_attrs).cast::<CompactAttribute>();

    if hasnulls != 0 || natts > (*tupleDescriptor).firstNonCachedOffsetAttr {
        return false;
    }

    /* Assert to protect callers who allocate fixed-size arrays */
    Assert!(natts <= INDEX_MAX_KEYS);

    let mut off: uint32 = 0;
    let mut attnum: usize = 0;
    while attnum < natts as usize {
        let cattr: *const CompactAttribute = cattrs.add(attnum);

        /* #ifdef USE_ASSERT_CHECKING: verify attcacheoff, as the C's loop does */
        if ASSERT_CHECKING {
            off = att_nominal_alignby(off as usize, (*cattr).attalignby as usize) as uint32;
            Assert!(off == (*cattr).attcacheoff as uint32);
            off = off.wrapping_add((*cattr).attlen as uint32);
        }

        *isnull.add(attnum) = false;
        *values.add(attnum) = fetch_att_noerr(
            tp.wrapping_offset((*cattr).attcacheoff as isize),
            (*cattr).attbyval,
            (*cattr).attlen as c_int,
        );
        attnum += 1;
    }
    let _ = off;

    true
}

/*
 * Convert an index tuple into Datum/isnull arrays,
 * without assuming any specific layout of the index tuple header.
 *
 * Caller must supply pointer to data area, pointer to nulls bitmap
 * (which can be NULL if !hasnulls), and hasnulls flag.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_deform_tuple_internal(
    tupleDescriptor: TupleDesc,
    values: *mut Datum,
    isnull: *mut bool,
    tp: *mut c_char,
    bp: *mut uint8,
    hasnulls: c_int,
) {
    /* PERF: see index_deform_tuple_fast */
    if index_deform_tuple_fast(tupleDescriptor, values, isnull, tp, hasnulls) {
        return;
    }

    index_deform_tuple_slow(tupleDescriptor, values, isnull, tp, bp, hasnulls);
}

/*
 * The body of 19.0's index_deform_tuple_internal, for the cases
 * index_deform_tuple_fast does not take.
 */
#[inline(never)]
unsafe fn index_deform_tuple_slow(
    tupleDescriptor: TupleDesc,
    values: *mut Datum,
    isnull: *mut bool,
    tp: *mut c_char,
    bp: *mut uint8,
    hasnulls: c_int,
) {
    let mut cattr: *mut CompactAttribute;
    let natts: c_int = (*tupleDescriptor).natts; /* number of atts to extract */
    let mut attnum: c_int = 0;
    let mut off: uint32 = 0; /* offset in tuple data */
    let mut firstNonCacheOffsetAttr: c_int;
    let firstNullAttr: c_int;

    /* Assert to protect callers who allocate fixed-size arrays */
    Assert!(natts <= INDEX_MAX_KEYS);

    /* Did someone forget to call TupleDescFinalize()? */
    Assert!((*tupleDescriptor).firstNonCachedOffsetAttr >= 0);

    firstNonCacheOffsetAttr = Min((*tupleDescriptor).firstNonCachedOffsetAttr, natts);

    if hasnulls != 0 {
        firstNullAttr = first_null_attr(bp, natts);
        firstNonCacheOffsetAttr = Min(firstNonCacheOffsetAttr, firstNullAttr);
    } else {
        firstNullAttr = natts;
    }

    if firstNonCacheOffsetAttr > 0 {
        /* #ifdef USE_ASSERT_CHECKING */
        /* In Assert enabled builds, verify attcacheoff is correct */
        if ASSERT_CHECKING {
            off = 0;
        }
        /* #endif */

        loop {
            *isnull.offset(attnum as isize) = false;
            cattr = TupleDescCompactAttr(tupleDescriptor, attnum);

            /* #ifdef USE_ASSERT_CHECKING */
            if ASSERT_CHECKING {
                off = att_nominal_alignby(off as usize, (*cattr).attalignby as usize) as uint32;
                Assert!(off == (*cattr).attcacheoff as uint32);
                off = off.wrapping_add((*cattr).attlen as uint32);
            }
            /* #endif */

            *values.offset(attnum as isize) = fetch_att_noerr(
                tp.wrapping_offset((*cattr).attcacheoff as isize),
                (*cattr).attbyval,
                (*cattr).attlen as c_int,
            );
            attnum += 1;
            if attnum >= firstNonCacheOffsetAttr {
                break;
            }
        }

        off = ((*cattr).attcacheoff as c_int).wrapping_add((*cattr).attlen as c_int) as uint32;
    }

    while attnum < firstNullAttr {
        *isnull.offset(attnum as isize) = false;
        cattr = TupleDescCompactAttr(tupleDescriptor, attnum);

        /* align 'off', fetch the datum, and increment off beyond the datum */
        *values.offset(attnum as isize) = align_fetch_then_add(
            tp,
            &raw mut off,
            (*cattr).attbyval,
            (*cattr).attlen as c_int,
            (*cattr).attalignby,
        );
        attnum += 1;
    }

    while attnum < natts {
        Assert!(hasnulls != 0);

        if att_isnull(attnum, bp) {
            *values.offset(attnum as isize) = 0 as Datum;
            *isnull.offset(attnum as isize) = true;
            attnum += 1;
            continue;
        }

        *isnull.offset(attnum as isize) = false;
        cattr = TupleDescCompactAttr(tupleDescriptor, attnum);

        /* align 'off', fetch the attr's value, and increment off beyond it */
        *values.offset(attnum as isize) = align_fetch_then_add(
            tp,
            &raw mut off,
            (*cattr).attbyval,
            (*cattr).attlen as c_int,
            (*cattr).attalignby,
        );
        attnum += 1;
    }
}

/*
 * Create a palloc'd copy of an index tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CopyIndexTuple(source: IndexTuple) -> IndexTuple {
    let result: IndexTuple;
    let size: Size;

    size = IndexTupleSize(source);
    result = palloc(size) as IndexTuple;
    memcpy(result as *mut c_void, source as *const c_void, size);
    result
}

/*
 * Create a palloc'd copy of an index tuple, leaving only the first
 * leavenatts attributes remaining.
 *
 * Truncation is guaranteed to result in an index tuple that is no
 * larger than the original.  It is safe to use the IndexTuple with
 * the original tuple descriptor, but caller must avoid actually
 * accessing truncated attributes from returned tuple!  In practice
 * this means that index_getattr() must be called with special care,
 * and that the truncated tuple should only ever be accessed by code
 * under caller's direct control.
 *
 * It's safe to call this function with a buffer lock held, since it
 * never performs external table access.  If it ever became possible
 * for index tuples to contain EXTERNAL TOAST values, then this would
 * have to be revisited.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_truncate_tuple(
    sourceDescriptor: TupleDesc,
    source: IndexTuple,
    leavenatts: c_int,
) -> IndexTuple {
    let truncdesc: TupleDesc;
    /* uninitialized in the C */
    let mut values: [Datum; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut isnull: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize];
    let truncated: IndexTuple;

    Assert!(leavenatts <= (*sourceDescriptor).natts);

    /* Easy case: no truncation actually required */
    if leavenatts == (*sourceDescriptor).natts {
        return CopyIndexTuple(source);
    }

    /* Create temporary truncated tuple descriptor */
    truncdesc = CreateTupleDescTruncatedCopy(sourceDescriptor, leavenatts);

    /* Deform, form copy of tuple with fewer attributes */
    index_deform_tuple(source, truncdesc, values.as_mut_ptr(), isnull.as_mut_ptr());
    truncated = index_form_tuple(truncdesc, values.as_ptr(), isnull.as_ptr());
    (*truncated).t_tid = (*source).t_tid;
    Assert!(IndexTupleSize(truncated) <= IndexTupleSize(source));

    /*
     * Cannot leak memory here, CreateTupleDescTruncatedCopy() doesn't
     * allocate any inner structure, so, plain pfree() should clean all
     * allocated memory
     */
    pfree(truncdesc as *mut c_void);

    truncated
}
