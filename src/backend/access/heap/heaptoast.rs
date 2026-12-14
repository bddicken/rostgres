/*-------------------------------------------------------------------------
 *
 * heaptoast.rs
 *	  Heap-specific definitions for external and compressed storage
 *	  of variable size attributes.
 *
 * Copyright (c) 2000-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/heap/heaptoast.rs
 *
 * Ported from heaptoast.c.
 *
 *
 * INTERFACE ROUTINES
 *		heap_toast_insert_or_update -
 *			Try to make a given tuple fit into one page by compressing
 *			or moving off attributes
 *
 *		heap_toast_delete -
 *			Reclaim toast storage when a tuple is deleted
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(heap_toast_delete(_, _, _));
pg_check_decl!(heap_toast_insert_or_update(_, _, _, _));
pg_check_decl!(toast_flatten_tuple(_, _));
pg_check_decl!(toast_flatten_tuple_to_datum(_, _, _));
pg_check_decl!(toast_build_flattened_tuple(_, _, _));
pg_check_decl!(heap_fetch_toast_slice(_, _, _, _, _, _));

/* ----------
 * heap_toast_delete -
 *
 *	Cascaded delete toast-entries on DELETE
 * ----------
 */
/*
 * PERF: not inlined into heap_delete(), whose frame would otherwise carry this
 * function's two arrays of MaxHeapAttributeNumber entries (14 kB) and touch
 * them at every call to probe the stack; the C compiles the two in separate
 * files.
 */
#[inline(never)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_toast_delete(rel: Relation, oldtup: HeapTuple, is_speculative: bool) {
    let tupleDesc: TupleDesc;
    let mut toast_values = MaybeUninit::<[Datum; MaxHeapAttributeNumber as usize]>::uninit();
    let mut toast_isnull = MaybeUninit::<[bool; MaxHeapAttributeNumber as usize]>::uninit();

    /*
     * We should only ever be called for tuples of plain relations or
     * materialized views --- recursing on a toast rel is bad news.
     */
    Assert!(
        (*(*rel).rd_rel).relkind == RELKIND_RELATION as c_char
            || (*(*rel).rd_rel).relkind == RELKIND_MATVIEW as c_char
    );

    /*
     * Get the tuple descriptor and break down the tuple into fields.
     *
     * NOTE: it's debatable whether to use heap_deform_tuple() here or just
     * heap_getattr() only the varlena columns.  The latter could win if there
     * are few varlena columns and many non-varlena ones. However,
     * heap_deform_tuple costs only O(N) while the heap_getattr way would cost
     * O(N^2) if there are many varlena columns, so it seems better to err on
     * the side of linear cost.  (We won't even be here unless there's at
     * least one varlena column, by the way.)
     */
    tupleDesc = (*rel).rd_att;

    Assert!((*tupleDesc).natts <= MaxHeapAttributeNumber);
    heap_deform_tuple(
        oldtup,
        tupleDesc,
        toast_values.as_mut_ptr() as *mut Datum,
        toast_isnull.as_mut_ptr() as *mut bool,
    );

    /* Do the real work. */
    toast_delete_external(
        rel,
        toast_values.as_ptr() as *const Datum,
        toast_isnull.as_ptr() as *const bool,
        is_speculative,
    );
}

/* ----------
 * heap_toast_insert_or_update -
 *
 *	Delete no-longer-used toast-entries and create new ones to
 *	make the new tuple fit on INSERT or UPDATE
 *
 * Inputs:
 *	newtup: the candidate new tuple to be inserted
 *	oldtup: the old row version for UPDATE, or NULL for INSERT
 *	options: options to be passed to heap_insert() for toast rows
 * Result:
 *	either newtup if no toasting is needed, or a palloc'd modified tuple
 *	that is what should actually get stored
 *
 * NOTE: neither newtup nor oldtup will be modified.  This is a change
 * from the pre-8.1 API of this routine.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_toast_insert_or_update(
    rel: Relation,
    newtup: HeapTuple,
    oldtup: HeapTuple,
    mut options: uint32,
) -> HeapTuple {
    let result_tuple: HeapTuple;
    let tupleDesc: TupleDesc;
    let numAttrs: c_int;

    let mut maxDataLen: Size;
    let mut hoff: Size;

    let mut toast_isnull_buf = MaybeUninit::<[bool; MaxHeapAttributeNumber as usize]>::uninit();
    let mut toast_oldisnull_buf = MaybeUninit::<[bool; MaxHeapAttributeNumber as usize]>::uninit();
    let mut toast_values_buf = MaybeUninit::<[Datum; MaxHeapAttributeNumber as usize]>::uninit();
    let mut toast_oldvalues_buf = MaybeUninit::<[Datum; MaxHeapAttributeNumber as usize]>::uninit();
    let mut toast_attr_buf =
        MaybeUninit::<[ToastAttrInfo; MaxHeapAttributeNumber as usize]>::uninit();
    let toast_isnull: *mut bool = toast_isnull_buf.as_mut_ptr() as *mut bool;
    let toast_oldisnull: *mut bool = toast_oldisnull_buf.as_mut_ptr() as *mut bool;
    let toast_values: *mut Datum = toast_values_buf.as_mut_ptr() as *mut Datum;
    let toast_oldvalues: *mut Datum = toast_oldvalues_buf.as_mut_ptr() as *mut Datum;
    let toast_attr: *mut ToastAttrInfo = toast_attr_buf.as_mut_ptr() as *mut ToastAttrInfo;
    /* uninitialized in the C */
    let mut ttc: ToastTupleContext = core::mem::zeroed();

    /*
     * Ignore the INSERT_SPECULATIVE option. Speculative insertions/super
     * deletions just normally insert/delete the toast values. It seems
     * easiest to deal with that here, instead on, potentially, multiple
     * callers.
     */
    /* ~HEAP_INSERT_SPECULATIVE is an int, converted to uint32 */
    options &= !HEAP_INSERT_SPECULATIVE as uint32;

    /*
     * We should only ever be called for tuples of plain relations or
     * materialized views --- recursing on a toast rel is bad news.
     */
    Assert!(
        (*(*rel).rd_rel).relkind == RELKIND_RELATION as c_char
            || (*(*rel).rd_rel).relkind == RELKIND_MATVIEW as c_char
    );

    /*
     * Get the tuple descriptor and break down the tuple(s) into fields.
     */
    tupleDesc = (*rel).rd_att;
    numAttrs = (*tupleDesc).natts;

    Assert!(numAttrs <= MaxHeapAttributeNumber);
    heap_deform_tuple(newtup, tupleDesc, toast_values, toast_isnull);
    if !oldtup.is_null() {
        heap_deform_tuple(oldtup, tupleDesc, toast_oldvalues, toast_oldisnull);
    }

    /* ----------
     * Prepare for toasting
     * ----------
     */
    ttc.ttc_rel = rel;
    ttc.ttc_values = toast_values;
    ttc.ttc_isnull = toast_isnull;
    if oldtup.is_null() {
        ttc.ttc_oldvalues = null_mut();
        ttc.ttc_oldisnull = null_mut();
    } else {
        ttc.ttc_oldvalues = toast_oldvalues;
        ttc.ttc_oldisnull = toast_oldisnull;
    }
    ttc.ttc_attr = toast_attr;
    toast_tuple_init(&raw mut ttc);

    /* ----------
     * Compress and/or save external until data fits into target length
     *
     *	1: Inline compress attributes with attstorage EXTENDED, and store very
     *	   large attributes with attstorage EXTENDED or EXTERNAL external
     *	   immediately
     *	2: Store attributes with attstorage EXTENDED or EXTERNAL external
     *	3: Inline compress attributes with attstorage MAIN
     *	4: Store attributes with attstorage MAIN external
     * ----------
     */

    /* compute header overhead --- this should match heap_form_tuple() */
    hoff = SizeofHeapTupleHeader;
    if (ttc.ttc_flags as c_int & TOAST_HAS_NULLS) != 0 {
        /* the int is converted to size_t */
        hoff = hoff.wrapping_add(BITMAPLEN(numAttrs) as Size);
    }
    hoff = MAXALIGN(hoff);
    /* now convert to a limit on the tuple data size */
    /*
     * In size_t: a toast_tuple_target below hoff (128 against up to 224)
     * wraps, as in the C.
     */
    maxDataLen = RelationGetToastTupleTarget(rel, TOAST_TUPLE_TARGET).wrapping_sub(hoff);

    /*
     * Look for attributes with attstorage EXTENDED to compress.  Also find
     * large attributes with attstorage EXTENDED or EXTERNAL, and store them
     * external.
     */
    while heap_compute_data_size_ext(tupleDesc, toast_values, toast_isnull, true) > maxDataLen {
        let biggest_attno: c_int;

        biggest_attno = toast_tuple_find_biggest_attribute(&raw mut ttc, true, false);
        if biggest_attno < 0 {
            break;
        }

        /*
         * Attempt to compress it inline, if it has attstorage EXTENDED
         */
        if (*TupleDescAttr(tupleDesc, biggest_attno)).attstorage == TYPSTORAGE_EXTENDED as c_char {
            toast_tuple_try_compression(&raw mut ttc, biggest_attno);
        } else {
            /*
             * has attstorage EXTERNAL, ignore on subsequent compression
             * passes
             */
            /* computed in int, truncated to the uint8 */
            (*toast_attr.offset(biggest_attno as isize)).tai_colflags =
                ((*toast_attr.offset(biggest_attno as isize)).tai_colflags as c_int
                    | TOASTCOL_INCOMPRESSIBLE) as uint8;
        }

        /*
         * If this value is by itself more than maxDataLen (after compression
         * if any), push it out to the toast table immediately, if possible.
         * This avoids uselessly compressing other fields in the common case
         * where we have one long field and several short ones.
         *
         * XXX maybe the threshold should be less than maxDataLen?
         */
        /* tai_size (int32) is converted to size_t */
        if (*toast_attr.offset(biggest_attno as isize)).tai_size as Size > maxDataLen
            && (*(*rel).rd_rel).reltoastrelid != InvalidOid
        {
            toast_tuple_externalize(&raw mut ttc, biggest_attno, options);
        }
    }

    /*
     * Second we look for attributes of attstorage EXTENDED or EXTERNAL that
     * are still inline, and make them external.  But skip this if there's no
     * toast table to push them to.
     */
    while heap_compute_data_size_ext(tupleDesc, toast_values, toast_isnull, true) > maxDataLen
        && (*(*rel).rd_rel).reltoastrelid != InvalidOid
    {
        let biggest_attno: c_int;

        biggest_attno = toast_tuple_find_biggest_attribute(&raw mut ttc, false, false);
        if biggest_attno < 0 {
            break;
        }
        toast_tuple_externalize(&raw mut ttc, biggest_attno, options);
    }

    /*
     * Round 3 - this time we take attributes with storage MAIN into
     * compression
     */
    while heap_compute_data_size_ext(tupleDesc, toast_values, toast_isnull, true) > maxDataLen {
        let biggest_attno: c_int;

        biggest_attno = toast_tuple_find_biggest_attribute(&raw mut ttc, true, true);
        if biggest_attno < 0 {
            break;
        }

        toast_tuple_try_compression(&raw mut ttc, biggest_attno);
    }

    /*
     * Finally we store attributes of type MAIN externally.  At this point we
     * increase the target tuple size, so that MAIN attributes aren't stored
     * externally unless really necessary.
     */
    maxDataLen = TOAST_TUPLE_TARGET_MAIN.wrapping_sub(hoff);

    while heap_compute_data_size_ext(tupleDesc, toast_values, toast_isnull, true) > maxDataLen
        && (*(*rel).rd_rel).reltoastrelid != InvalidOid
    {
        let biggest_attno: c_int;

        biggest_attno = toast_tuple_find_biggest_attribute(&raw mut ttc, false, true);
        if biggest_attno < 0 {
            break;
        }

        toast_tuple_externalize(&raw mut ttc, biggest_attno, options);
    }

    /*
     * In the case we toasted any values, we need to build a new heap tuple
     * with the changed values.
     */
    if (ttc.ttc_flags as c_int & TOAST_NEEDS_CHANGE) != 0 {
        let olddata: HeapTupleHeader = (*newtup).t_data;
        let new_data: HeapTupleHeader;
        let mut new_header_len: int32;
        let new_data_len: int32;
        let new_tuple_len: int32;

        /*
         * Calculate the new size of the tuple.
         *
         * Note: we used to assume here that the old tuple's t_hoff must equal
         * the new_header_len value, but that was incorrect.  The old tuple
         * might have a smaller-than-current natts, if there's been an ALTER
         * TABLE ADD COLUMN since it was stored; and that would lead to a
         * different conclusion about the size of the null bitmap, or even
         * whether there needs to be one at all.
         */
        new_header_len = SizeofHeapTupleHeader as int32;
        if (ttc.ttc_flags as c_int & TOAST_HAS_NULLS) != 0 {
            new_header_len = new_header_len.wrapping_add(BITMAPLEN(numAttrs));
        }
        /* MAXALIGN computes in uintptr_t; the result is converted back to int32 */
        new_header_len = MAXALIGN(new_header_len as usize) as int32;
        new_data_len = heap_compute_data_size(tupleDesc, toast_values, toast_isnull) as int32;
        new_tuple_len = new_header_len.wrapping_add(new_data_len);

        /*
         * Allocate and zero the space needed, and fill HeapTupleData fields.
         */
        result_tuple = palloc0(HEAPTUPLESIZE.wrapping_add(new_tuple_len as Size)) as HeapTuple;
        (*result_tuple).t_len = new_tuple_len as uint32;
        (*result_tuple).t_self = (*newtup).t_self;
        (*result_tuple).t_tableOid = (*newtup).t_tableOid;
        new_data = (result_tuple as *mut c_char).add(HEAPTUPLESIZE) as HeapTupleHeader;
        (*result_tuple).t_data = new_data;

        /*
         * Copy the existing tuple header, but adjust natts and t_hoff.
         */
        memcpy(
            new_data as *mut c_void,
            olddata as *const c_void,
            SizeofHeapTupleHeader,
        );
        HeapTupleHeaderSetNatts(new_data, numAttrs);
        (*new_data).t_hoff = new_header_len as uint8;

        /* Copy over the data, and fill the null bitmap if needed */
        heap_fill_tuple(
            tupleDesc,
            toast_values,
            toast_isnull,
            (new_data as *mut c_char).offset(new_header_len as isize),
            new_data_len as Size,
            &raw mut (*new_data).t_infomask,
            if (ttc.ttc_flags as c_int & TOAST_HAS_NULLS) != 0 {
                (&raw mut (*new_data).t_bits) as *mut uint8
            } else {
                null_mut()
            },
        );
    } else {
        result_tuple = newtup;
    }

    toast_tuple_cleanup(&raw mut ttc);

    result_tuple
}

/* ----------
 * toast_flatten_tuple -
 *
 *	"Flatten" a tuple to contain no out-of-line toasted fields.
 *	(This does not eliminate compressed or short-header datums.)
 *
 *	Note: we expect the caller already checked HeapTupleHasExternal(tup),
 *	so there is no need for a short-circuit path.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_flatten_tuple(tup: HeapTuple, tupleDesc: TupleDesc) -> HeapTuple {
    let new_tuple: HeapTuple;
    let numAttrs: c_int = (*tupleDesc).natts;
    let mut i: c_int;
    let mut toast_values_buf = MaybeUninit::<[Datum; MaxTupleAttributeNumber as usize]>::uninit();
    let mut toast_isnull_buf = MaybeUninit::<[bool; MaxTupleAttributeNumber as usize]>::uninit();
    let mut toast_free_buf = MaybeUninit::<[bool; MaxTupleAttributeNumber as usize]>::uninit();
    let toast_values: *mut Datum = toast_values_buf.as_mut_ptr() as *mut Datum;
    let toast_isnull: *mut bool = toast_isnull_buf.as_mut_ptr() as *mut bool;
    let toast_free: *mut bool = toast_free_buf.as_mut_ptr() as *mut bool;

    /*
     * Break down the tuple into fields.
     */
    Assert!(numAttrs <= MaxTupleAttributeNumber);
    heap_deform_tuple(tup, tupleDesc, toast_values, toast_isnull);

    /* numAttrs (an int) is converted to size_t */
    memset(
        toast_free as *mut c_void,
        0,
        (numAttrs as Size).wrapping_mul(size_of::<bool>()),
    );

    i = 0;
    while i < numAttrs {
        /*
         * Look at non-null varlena attributes
         */
        if !*toast_isnull.offset(i as isize) && (*TupleDescCompactAttr(tupleDesc, i)).attlen == -1 {
            let mut new_value: *mut varlena;

            new_value = DatumGetPointer(*toast_values.offset(i as isize)) as *mut varlena;
            if VARATT_IS_EXTERNAL(new_value) {
                new_value = detoast_external_attr(new_value);
                *toast_values.offset(i as isize) = PointerGetDatum(new_value);
                *toast_free.offset(i as isize) = true;
            }
        }
        i += 1;
    }

    /*
     * Form the reconfigured tuple.
     */
    new_tuple = heap_form_tuple(tupleDesc, toast_values, toast_isnull);

    /*
     * Be sure to copy the tuple's identity fields.  We also make a point of
     * copying visibility info, just in case anybody looks at those fields in
     * a syscache entry.
     */
    (*new_tuple).t_self = (*tup).t_self;
    (*new_tuple).t_tableOid = (*tup).t_tableOid;

    (*(*new_tuple).t_data).t_choice = (*(*tup).t_data).t_choice;
    (*(*new_tuple).t_data).t_ctid = (*(*tup).t_data).t_ctid;
    /* each computed in int, truncated to the uint16 */
    (*(*new_tuple).t_data).t_infomask =
        ((*(*new_tuple).t_data).t_infomask as c_int & !HEAP_XACT_MASK) as uint16;
    (*(*new_tuple).t_data).t_infomask = ((*(*new_tuple).t_data).t_infomask as c_int
        | ((*(*tup).t_data).t_infomask as c_int & HEAP_XACT_MASK))
        as uint16;
    (*(*new_tuple).t_data).t_infomask2 =
        ((*(*new_tuple).t_data).t_infomask2 as c_int & !HEAP2_XACT_MASK) as uint16;
    (*(*new_tuple).t_data).t_infomask2 = ((*(*new_tuple).t_data).t_infomask2 as c_int
        | ((*(*tup).t_data).t_infomask2 as c_int & HEAP2_XACT_MASK))
        as uint16;

    /*
     * If the input tuple is a datum tuple, need to set its length (which was
     * reset by the t_choice assignment above).
     *
     * If it was versioned and had fewer attributes than the descriptor, it
     * will now be full-width and as part of that might have a different
     * version.
     */
    if HeapTupleHeaderIsDatum((*tup).t_data) {
        heap_tuple_set_datum((*new_tuple).t_data, tupleDesc, (*new_tuple).t_len);
    }

    /*
     * Free allocated temp values
     */
    i = 0;
    while i < numAttrs {
        if *toast_free.offset(i as isize) {
            pfree(DatumGetPointer(*toast_values.offset(i as isize)));
        }
        i += 1;
    }

    new_tuple
}

/* ----------
 * toast_flatten_tuple_to_datum -
 *
 *	"Flatten" a tuple containing out-of-line toasted fields into a Datum.
 *	The result is always palloc'd in the current memory context.
 *
 *	We have a general rule that Datums of container types (rows, arrays,
 *	ranges, etc) must not contain any external TOAST pointers.  Without
 *	this rule, we'd have to look inside each Datum when preparing a tuple
 *	for storage, which would be expensive and would fail to extend cleanly
 *	to new sorts of container types.
 *
 *	However, we don't want to say that tuples represented as HeapTuples
 *	can't contain toasted fields, so instead this routine should be called
 *	when such a HeapTuple is being converted into a Datum.
 *
 *	While we're at it, we decompress any compressed fields too.  This is not
 *	necessary for correctness, but reflects an expectation that compression
 *	will be more effective if applied to the whole tuple not individual
 *	fields.  We are not so concerned about that that we want to deconstruct
 *	and reconstruct tuples just to get rid of compressed fields, however.
 *	So callers typically won't call this unless they see that the tuple has
 *	at least one external field.
 *
 *	On the other hand, in-line short-header varlena fields are left alone.
 *	If we "untoasted" them here, they'd just get changed back to short-header
 *	format anyway within heap_fill_tuple.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_flatten_tuple_to_datum(
    tup: HeapTupleHeader,
    tup_len: uint32,
    tupleDesc: TupleDesc,
) -> Datum {
    let new_data: HeapTupleHeader;
    let mut new_header_len: int32;
    let new_data_len: int32;
    let new_tuple_len: int32;
    let mut tmptup = MaybeUninit::<HeapTupleData>::uninit();
    let numAttrs: c_int = (*tupleDesc).natts;
    let mut i: c_int;
    let mut has_nulls: bool = false;
    let mut toast_values_buf = MaybeUninit::<[Datum; MaxTupleAttributeNumber as usize]>::uninit();
    let mut toast_isnull_buf = MaybeUninit::<[bool; MaxTupleAttributeNumber as usize]>::uninit();
    let mut toast_free_buf = MaybeUninit::<[bool; MaxTupleAttributeNumber as usize]>::uninit();
    let toast_values: *mut Datum = toast_values_buf.as_mut_ptr() as *mut Datum;
    let toast_isnull: *mut bool = toast_isnull_buf.as_mut_ptr() as *mut bool;
    let toast_free: *mut bool = toast_free_buf.as_mut_ptr() as *mut bool;

    /* Build a temporary HeapTuple control structure */
    (*tmptup.as_mut_ptr()).t_len = tup_len;
    ItemPointerSetInvalid(&raw mut (*tmptup.as_mut_ptr()).t_self);
    (*tmptup.as_mut_ptr()).t_tableOid = InvalidOid;
    (*tmptup.as_mut_ptr()).t_data = tup;

    /*
     * Break down the tuple into fields.
     */
    Assert!(numAttrs <= MaxTupleAttributeNumber);
    heap_deform_tuple(tmptup.as_mut_ptr(), tupleDesc, toast_values, toast_isnull);

    /* numAttrs (an int) is converted to size_t */
    memset(
        toast_free as *mut c_void,
        0,
        (numAttrs as Size).wrapping_mul(size_of::<bool>()),
    );

    i = 0;
    while i < numAttrs {
        /*
         * Look at non-null varlena attributes
         */
        if *toast_isnull.offset(i as isize) {
            has_nulls = true;
        } else if (*TupleDescCompactAttr(tupleDesc, i)).attlen == -1 {
            let mut new_value: *mut varlena;

            new_value = DatumGetPointer(*toast_values.offset(i as isize)) as *mut varlena;
            if VARATT_IS_EXTERNAL(new_value) || VARATT_IS_COMPRESSED(new_value) {
                new_value = detoast_attr(new_value);
                *toast_values.offset(i as isize) = PointerGetDatum(new_value);
                *toast_free.offset(i as isize) = true;
            }
        }
        i += 1;
    }

    /*
     * Calculate the new size of the tuple.
     *
     * This should match the reconstruction code in
     * heap_toast_insert_or_update.
     */
    new_header_len = SizeofHeapTupleHeader as int32;
    if has_nulls {
        new_header_len = new_header_len.wrapping_add(BITMAPLEN(numAttrs));
    }
    /* MAXALIGN computes in uintptr_t; the result is converted back to int32 */
    new_header_len = MAXALIGN(new_header_len as usize) as int32;
    new_data_len = heap_compute_data_size(tupleDesc, toast_values, toast_isnull) as int32;
    new_tuple_len = new_header_len.wrapping_add(new_data_len);

    new_data = palloc0(new_tuple_len as Size) as HeapTupleHeader;

    /*
     * Copy the existing tuple header, but adjust natts and t_hoff.
     */
    memcpy(
        new_data as *mut c_void,
        tup as *const c_void,
        SizeofHeapTupleHeader,
    );
    HeapTupleHeaderSetNatts(new_data, numAttrs);
    (*new_data).t_hoff = new_header_len as uint8;

    /* Set the composite-Datum header fields correctly */
    heap_tuple_set_datum(new_data, tupleDesc, new_tuple_len as uint32);

    /* Copy over the data, and fill the null bitmap if needed */
    heap_fill_tuple(
        tupleDesc,
        toast_values,
        toast_isnull,
        (new_data as *mut c_char).offset(new_header_len as isize),
        new_data_len as Size,
        &raw mut (*new_data).t_infomask,
        if has_nulls {
            (&raw mut (*new_data).t_bits) as *mut uint8
        } else {
            null_mut()
        },
    );

    /*
     * Free allocated temp values
     */
    i = 0;
    while i < numAttrs {
        if *toast_free.offset(i as isize) {
            pfree(DatumGetPointer(*toast_values.offset(i as isize)));
        }
        i += 1;
    }

    PointerGetDatum(new_data)
}

/* ----------
 * toast_build_flattened_tuple -
 *
 *	Build a tuple containing no out-of-line toasted fields.
 *	(This does not eliminate compressed or short-header datums.)
 *
 *	This is essentially just like heap_form_tuple, except that it will
 *	expand any external-data pointers beforehand.
 *
 *	It's not very clear whether it would be preferable to decompress
 *	in-line compressed datums while at it.  For now, we don't.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_build_flattened_tuple(
    tupleDesc: TupleDesc,
    values: *const Datum,
    isnull: *const bool,
) -> HeapTuple {
    let new_tuple: HeapTuple;
    let numAttrs: c_int = (*tupleDesc).natts;
    let mut num_to_free: c_int;
    let mut i: c_int;
    let mut new_values_buf = MaybeUninit::<[Datum; MaxTupleAttributeNumber as usize]>::uninit();
    let mut freeable_values_buf =
        MaybeUninit::<[*mut c_void; MaxTupleAttributeNumber as usize]>::uninit();
    let new_values: *mut Datum = new_values_buf.as_mut_ptr() as *mut Datum;
    let freeable_values: *mut *mut c_void = freeable_values_buf.as_mut_ptr() as *mut *mut c_void;

    /*
     * We can pass the caller's isnull array directly to heap_form_tuple, but
     * we potentially need to modify the values array.
     */
    Assert!(numAttrs <= MaxTupleAttributeNumber);
    /* numAttrs (an int) is converted to size_t */
    memcpy(
        new_values as *mut c_void,
        values as *const c_void,
        (numAttrs as Size).wrapping_mul(size_of::<Datum>()),
    );

    num_to_free = 0;
    i = 0;
    while i < numAttrs {
        /*
         * Look at non-null varlena attributes
         */
        if !*isnull.offset(i as isize) && (*TupleDescCompactAttr(tupleDesc, i)).attlen == -1 {
            let mut new_value: *mut varlena;

            new_value = DatumGetPointer(*new_values.offset(i as isize)) as *mut varlena;
            if VARATT_IS_EXTERNAL(new_value) {
                new_value = detoast_external_attr(new_value);
                *new_values.offset(i as isize) = PointerGetDatum(new_value);
                /* freeable_values[num_to_free++] = new_value; */
                *freeable_values.offset(num_to_free as isize) = new_value as *mut c_void;
                num_to_free += 1;
            }
        }
        i += 1;
    }

    /*
     * Form the reconfigured tuple.
     */
    new_tuple = heap_form_tuple(tupleDesc, new_values, isnull);

    /*
     * Free allocated temp values
     */
    i = 0;
    while i < num_to_free {
        pfree(*freeable_values.offset(i as isize));
        i += 1;
    }

    new_tuple
}

/*
 * Fetch a TOAST slice from a heap table.
 *
 * toastrel is the relation from which chunks are to be fetched.
 * valueid identifies the TOAST value from which chunks are being fetched.
 * attrsize is the total size of the TOAST value.
 * sliceoffset is the byte offset within the TOAST value from which to fetch.
 * slicelength is the number of bytes to be fetched from the TOAST value.
 * result is the varlena into which the results should be written.
 */
/*
 * TOAST_MAX_CHUNK_SIZE is a size_t, so every expression below that combines
 * it with an int32 is computed in size_t (the int32 converted to it, a
 * negative one sign-extended) and converted back to int32 where it is
 * assigned.  The int32 sums and differences are computed in int, wrapping.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_fetch_toast_slice(
    toastrel: Relation,
    valueid: Oid,
    attrsize: int32,
    sliceoffset: int32,
    slicelength: int32,
    result: *mut varlena,
) {
    pg_func!(heap_fetch_toast_slice);
    let mut toastidxs: *mut Relation = null_mut();
    let mut toastkey_buf = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let toastkey: *mut ScanKeyData = toastkey_buf.as_mut_ptr() as *mut ScanKeyData;
    let toasttupDesc: TupleDesc = (*toastrel).rd_att;
    let nscankeys: c_int;
    let toastscan: SysScanDesc;
    let mut ttup: HeapTuple;
    let mut expectedchunk: int32;
    let totalchunks: int32 =
        ((attrsize.wrapping_sub(1) as Size / TOAST_MAX_CHUNK_SIZE).wrapping_add(1)) as int32;
    let startchunk: c_int;
    let endchunk: c_int;
    let mut num_indexes: c_int = 0;
    let validIndex: c_int;

    /* Look for the valid index of toast relation */
    validIndex = toast_open_indexes(
        toastrel,
        AccessShareLock as LOCKMODE,
        &raw mut toastidxs,
        &raw mut num_indexes,
    );

    startchunk = (sliceoffset as Size / TOAST_MAX_CHUNK_SIZE) as c_int;
    endchunk = (sliceoffset.wrapping_add(slicelength).wrapping_sub(1) as Size
        / TOAST_MAX_CHUNK_SIZE) as c_int;
    Assert!(endchunk <= totalchunks);

    /* Set up a scan key to fetch from the index. */
    ScanKeyInit(
        toastkey.add(0),
        1 as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(valueid),
    );

    /*
     * No additional condition if fetching all chunks. Otherwise, use an
     * equality condition for one chunk, and a range condition otherwise.
     */
    if startchunk == 0 && endchunk == totalchunks.wrapping_sub(1) {
        nscankeys = 1;
    } else if startchunk == endchunk {
        ScanKeyInit(
            toastkey.add(1),
            2 as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_INT4EQ as RegProcedure,
            Int32GetDatum(startchunk),
        );
        nscankeys = 2;
    } else {
        ScanKeyInit(
            toastkey.add(1),
            2 as AttrNumber,
            BTGreaterEqualStrategyNumber as StrategyNumber,
            F_INT4GE as RegProcedure,
            Int32GetDatum(startchunk),
        );
        ScanKeyInit(
            toastkey.add(2),
            2 as AttrNumber,
            BTLessEqualStrategyNumber as StrategyNumber,
            F_INT4LE as RegProcedure,
            Int32GetDatum(endchunk),
        );
        nscankeys = 3;
    }

    /* Prepare for scan */
    toastscan = systable_beginscan_ordered(
        toastrel,
        *toastidxs.offset(validIndex as isize),
        get_toast_snapshot(),
        nscankeys,
        toastkey,
    );

    /*
     * Read the chunks by index
     *
     * The index is on (valueid, chunkidx) so they will come in order
     */
    expectedchunk = startchunk;
    loop {
        ttup = systable_getnext_ordered(toastscan, ForwardScanDirection);
        if ttup.is_null() {
            break;
        }
        let curchunk: int32;
        let chunk: Pointer;
        let mut isnull: bool = false;
        let chunkdata: *mut c_char;
        let chunksize: int32;
        let expected_size: int32;
        let mut chcpystrt: int32;
        let mut chcpyend: int32;

        /*
         * Have a chunk, extract the sequence number and the data
         */
        curchunk = DatumGetInt32(fastgetattr(ttup, 2, toasttupDesc, &raw mut isnull));
        Assert!(!isnull);
        chunk = DatumGetPointer(fastgetattr(ttup, 3, toasttupDesc, &raw mut isnull)) as Pointer;
        Assert!(!isnull);
        if !VARATT_IS_EXTENDED(chunk) {
            /* VARSIZE is a size_t; VARHDRSZ (an int) is converted to it */
            chunksize = VARSIZE(chunk).wrapping_sub(VARHDRSZ as Size) as int32;
            chunkdata = VARDATA(chunk);
        } else if VARATT_IS_SHORT(chunk) {
            /* could happen due to heap_form_tuple doing its thing */
            chunksize = VARSIZE_SHORT(chunk).wrapping_sub(VARHDRSZ_SHORT) as int32;
            chunkdata = VARDATA_SHORT(chunk);
        } else {
            /* should never happen */
            elog!(
                ERROR,
                "found toasted toast chunk for toast value %u in %s",
                valueid,
                RelationGetRelationName(toastrel)
            );
            /* chunksize = 0;		keep compiler quiet */
            /* chunkdata = NULL; (unreachable: elog(ERROR) does not return) */
        }

        /*
         * Some checks on the data we've found
         */
        if curchunk != expectedchunk {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg_internal!(
                    "unexpected chunk number %d (expected %d) for toast value %u in %s",
                    curchunk,
                    expectedchunk,
                    valueid,
                    RelationGetRelationName(toastrel)
                )
            );
        }
        if curchunk > endchunk {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg_internal!(
                    "unexpected chunk number %d (out of range %d..%d) for toast value %u in %s",
                    curchunk,
                    startchunk,
                    endchunk,
                    valueid,
                    RelationGetRelationName(toastrel)
                )
            );
        }
        /* the conditional expression is a size_t, converted to int32 */
        expected_size = (if curchunk < totalchunks.wrapping_sub(1) {
            TOAST_MAX_CHUNK_SIZE
        } else {
            (attrsize as Size).wrapping_sub(
                (totalchunks.wrapping_sub(1) as Size).wrapping_mul(TOAST_MAX_CHUNK_SIZE),
            )
        }) as int32;
        if chunksize != expected_size {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg_internal!(
                    "unexpected chunk size %d (expected %d) in chunk %d of %d for toast value %u in %s",
                    chunksize,
                    expected_size,
                    curchunk,
                    totalchunks,
                    valueid,
                    RelationGetRelationName(toastrel)
                )
            );
        }

        /*
         * Copy the data into proper place in our result
         */
        chcpystrt = 0;
        chcpyend = chunksize.wrapping_sub(1);
        if curchunk == startchunk {
            chcpystrt = (sliceoffset as Size % TOAST_MAX_CHUNK_SIZE) as int32;
        }
        if curchunk == endchunk {
            chcpyend = (sliceoffset.wrapping_add(slicelength).wrapping_sub(1) as Size
                % TOAST_MAX_CHUNK_SIZE) as int32;
        }

        /*
         * VARDATA(result) + curchunk * TOAST_MAX_CHUNK_SIZE - sliceoffset +
         * chcpystrt: the pointer plus a size_t, minus an int, plus an int,
         * left to right.  The length is an int, converted to size_t.
         */
        memcpy(
            VARDATA(result)
                .wrapping_add((curchunk as Size).wrapping_mul(TOAST_MAX_CHUNK_SIZE))
                .wrapping_offset(-(sliceoffset as isize))
                .wrapping_offset(chcpystrt as isize) as *mut c_void,
            chunkdata.wrapping_offset(chcpystrt as isize) as *const c_void,
            (chcpyend.wrapping_sub(chcpystrt).wrapping_add(1)) as Size,
        );

        expectedchunk = expectedchunk.wrapping_add(1);
    }

    /*
     * Final checks that we successfully fetched the datum
     */
    if expectedchunk != endchunk.wrapping_add(1) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg_internal!(
                "missing chunk number %d for toast value %u in %s",
                expectedchunk,
                valueid,
                RelationGetRelationName(toastrel)
            )
        );
    }

    /* End scan and close indexes. */
    systable_endscan_ordered(toastscan);
    toast_close_indexes(toastidxs, num_indexes, AccessShareLock as LOCKMODE);
}
