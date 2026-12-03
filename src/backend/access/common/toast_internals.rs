/*-------------------------------------------------------------------------
 *
 * toast_internals.rs
 *	  Functions for internal use by the TOAST system.
 *
 * Copyright (c) 2000-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/access/common/toast_internals.rs
 *
 * Ported from toast_internals.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{ManuallyDrop, MaybeUninit, align_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(toast_compress_datum(_, _));
pg_check_decl!(toast_save_datum(_, _, _, _));
pg_check_decl!(toast_delete_datum(_, _, _));
pg_check_decl!(toast_get_valid_index(_, _));
pg_check_decl!(toast_open_indexes(_, _, _, _));
pg_check_decl!(toast_close_indexes(_, _, _));
pg_check_decl!(get_toast_snapshot());

/*
 * The local of toast_save_datum()'s chunk loop:
 *
 *		union
 *		{
 *			alignas(int32) varlena hdr;
 *			/* this is to make the union big enough for a chunk: */
 *			char		data[TOAST_MAX_CHUNK_SIZE + VARHDRSZ];
 *		}			chunk_data;
 */
#[repr(C, align(4))]
union chunk_data_union {
    hdr: ManuallyDrop<varlena>,
    /* this is to make the union big enough for a chunk: */
    data: [c_char; TOAST_MAX_CHUNK_SIZE + VARHDRSZ as usize],
}

/* sizeof and alignof as the C compiler gives them (oracle headers, BLCKSZ 8192) */
const _: () = {
    assert!(BLCKSZ != 8192 || size_of::<chunk_data_union>() == 2000);
    assert!(align_of::<chunk_data_union>() == 4);
};

/* ----------
 * toast_compress_datum -
 *
 *	Create a compressed version of a varlena datum
 *
 *	If we fail (ie, compressed result is actually bigger than original)
 *	then return NULL.  We must not use compressed data if it'd expand
 *	the tuple!
 *
 *	We use VAR{SIZE,DATA}_ANY so we can handle short varlenas here without
 *	copying them.  But we can't handle external or compressed datums.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_compress_datum(value: Datum, mut cmethod: c_char) -> Datum {
    pg_func!(toast_compress_datum);
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut tmp: *mut varlena = null_mut();
    let valsize: int32;
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut cmid: ToastCompressionId = TOAST_INVALID_COMPRESSION_ID;

    Assert!(!VARATT_IS_EXTERNAL(DatumGetPointer(value)));
    Assert!(!VARATT_IS_COMPRESSED(DatumGetPointer(value)));

    valsize = VARSIZE_ANY_EXHDR(DatumGetPointer(value)) as int32;

    /* If the compression method is not valid, use the current default */
    if !CompressionMethodIsValid(cmethod) {
        cmethod = default_toast_compression as c_char;
    }

    /*
     * Call appropriate compression routine for the compression method.
     */
    match cmethod as c_int {
        c if c == TOAST_PGLZ_COMPRESSION as c_int => {
            tmp = pglz_compress_datum(DatumGetPointer(value) as *const varlena);
            cmid = TOAST_PGLZ_COMPRESSION_ID;
        }
        c if c == TOAST_LZ4_COMPRESSION as c_int => {
            tmp = lz4_compress_datum(DatumGetPointer(value) as *const varlena);
            cmid = TOAST_LZ4_COMPRESSION_ID;
        }
        _ => {
            elog!(ERROR, "invalid compression method %c", cmethod as c_int);
        }
    }

    if tmp.is_null() {
        return PointerGetDatum(null_mut::<c_void>());
    }

    /*
     * We recheck the actual size even if compression reports success, because
     * it might be satisfied with having saved as little as one byte in the
     * compressed data --- which could turn into a net loss once you consider
     * header and alignment padding.  Worst case, the compressed format might
     * require three padding bytes (plus header, which is included in
     * VARSIZE(tmp)), whereas the uncompressed format would take only one
     * header byte and no padding if the value is short enough.  So we insist
     * on a savings of more than 2 bytes to ensure we have a gain.
     */
    /* VARSIZE() is a Size: the int valsize - 2 is converted to size_t */
    if VARSIZE(tmp) < valsize.wrapping_sub(2) as Size {
        /* successful compression */
        Assert!(cmid != TOAST_INVALID_COMPRESSION_ID);
        TOAST_COMPRESS_SET_SIZE_AND_COMPRESS_METHOD(tmp, valsize, cmid);
        PointerGetDatum(tmp)
    } else {
        /* incompressible data */
        pfree(tmp as *mut c_void);
        PointerGetDatum(null_mut::<c_void>())
    }
}

/* ----------
 * toast_save_datum -
 *
 *	Save one single datum into the secondary relation and return
 *	a Datum reference for it.
 *
 * rel: the main relation we're working with (not the toast rel!)
 * value: datum to be pushed to toast storage
 * oldexternal: if not NULL, toast pointer previously representing the datum
 * options: options to be passed to heap_insert() for toast rows
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_save_datum(
    rel: Relation,
    value: Datum,
    oldexternal: *mut varlena,
    options: uint32,
) -> Datum {
    let toastrel: Relation;
    let mut toastidxs: *mut Relation = null_mut();
    let toasttupDesc: TupleDesc;
    let mycid: CommandId = GetCurrentCommandId(true);
    let result: *mut varlena;
    /* uninitialized in the C; every field is set below */
    let mut toast_pointer: varatt_external = MaybeUninit::zeroed().assume_init();
    let mut chunk_seq: int32 = 0;
    let mut data_p: *mut c_char;
    let mut data_todo: int32;
    let dval: Pointer = DatumGetPointer(value);
    let mut num_indexes: c_int = 0;
    let validIndex: c_int;

    Assert!(!VARATT_IS_EXTERNAL(dval));

    /*
     * Open the toast relation and its indexes.  We can use the index to check
     * uniqueness of the OID we assign to the toasted item, even though it has
     * additional columns besides OID.
     */
    toastrel = table_open((*(*rel).rd_rel).reltoastrelid, RowExclusiveLock as LOCKMODE);
    toasttupDesc = (*toastrel).rd_att;

    /* Open all the toast indexes and look for the valid one */
    validIndex = toast_open_indexes(
        toastrel,
        RowExclusiveLock as LOCKMODE,
        &raw mut toastidxs,
        &raw mut num_indexes,
    );

    INJECTION_POINT(c"toast-save-datum-indexes-opened".as_ptr(), null_mut());

    /*
     * Get the data pointer and length, and compute va_rawsize and va_extinfo.
     *
     * va_rawsize is the size of the equivalent fully uncompressed datum, so
     * we have to adjust for short headers.
     *
     * va_extinfo stored the actual size of the data payload in the toast
     * records and the compression method in first 2 bits if data is
     * compressed.
     */
    if VARATT_IS_SHORT(dval) {
        data_p = VARDATA_SHORT(dval);
        data_todo = VARSIZE_SHORT(dval).wrapping_sub(VARHDRSZ_SHORT) as int32;
        toast_pointer.va_rawsize = data_todo.wrapping_add(VARHDRSZ); /* as if not short */
        toast_pointer.va_extinfo = data_todo as uint32;
    } else if VARATT_IS_COMPRESSED(dval) {
        data_p = VARDATA(dval);
        data_todo = VARSIZE(dval).wrapping_sub(VARHDRSZ as Size) as int32;
        /* rawsize in a compressed datum is just the size of the payload */
        toast_pointer.va_rawsize =
            VARDATA_COMPRESSED_GET_EXTSIZE(dval).wrapping_add(VARHDRSZ as Size) as int32;

        /* set external size and compression method */
        VARATT_EXTERNAL_SET_SIZE_AND_COMPRESS_METHOD(
            &raw mut toast_pointer,
            data_todo,
            VARDATA_COMPRESSED_GET_COMPRESS_METHOD(dval),
        );
        /* Assert that the numbers look like it's compressed */
        Assert!(VARATT_EXTERNAL_IS_COMPRESSED(toast_pointer));
    } else {
        data_p = VARDATA(dval);
        data_todo = VARSIZE(dval).wrapping_sub(VARHDRSZ as Size) as int32;
        toast_pointer.va_rawsize = VARSIZE(dval) as int32;
        toast_pointer.va_extinfo = data_todo as uint32;
    }

    /*
     * Insert the correct table OID into the result TOAST pointer.
     *
     * Normally this is the actual OID of the target toast table, but during
     * table-rewriting operations such as CLUSTER, we have to insert the OID
     * of the table's real permanent toast table instead.  rd_toastoid is set
     * if we have to substitute such an OID.
     */
    if OidIsValid((*rel).rd_toastoid) {
        toast_pointer.va_toastrelid = (*rel).rd_toastoid;
    } else {
        toast_pointer.va_toastrelid = RelationGetRelid(toastrel);
    }

    /*
     * Choose an OID to use as the value ID for this toast value.
     *
     * Normally we just choose an unused OID within the toast table.  But
     * during table-rewriting operations where we are preserving an existing
     * toast table OID, we want to preserve toast value OIDs too.  So, if
     * rd_toastoid is set and we had a prior external value from that same
     * toast table, re-use its value ID.  If we didn't have a prior external
     * value (which is a corner case, but possible if the table's attstorage
     * options have been changed), we have to pick a value ID that doesn't
     * conflict with either new or existing toast value OIDs.
     */
    if !OidIsValid((*rel).rd_toastoid) {
        /* normal case: just choose an unused OID */
        toast_pointer.va_valueid = GetNewOidWithIndex(
            toastrel,
            RelationGetRelid(*toastidxs.offset(validIndex as isize)),
            1 as AttrNumber,
        );
    } else {
        /* rewrite case: check to see if value was in old toast table */
        toast_pointer.va_valueid = InvalidOid;
        if !oldexternal.is_null() {
            let mut old_toast_pointer = MaybeUninit::<varatt_external>::uninit();

            Assert!(VARATT_IS_EXTERNAL_ONDISK(oldexternal));
            /* Must copy to access aligned fields */
            VARATT_EXTERNAL_GET_POINTER(old_toast_pointer.as_mut_ptr(), oldexternal);
            if (*old_toast_pointer.as_ptr()).va_toastrelid == (*rel).rd_toastoid {
                /* This value came from the old toast table; reuse its OID */
                toast_pointer.va_valueid = (*old_toast_pointer.as_ptr()).va_valueid;

                /*
                 * There is a corner case here: the table rewrite might have
                 * to copy both live and recently-dead versions of a row, and
                 * those versions could easily reference the same toast value.
                 * When we copy the second or later version of such a row,
                 * reusing the OID will mean we select an OID that's already
                 * in the new toast table.  Check for that, and if so, just
                 * fall through without writing the data again.
                 *
                 * While annoying and ugly-looking, this is a good thing
                 * because it ensures that we wind up with only one copy of
                 * the toast value when there is only one copy in the old
                 * toast table.  Before we detected this case, we'd have made
                 * multiple copies, wasting space; and what's worse, the
                 * copies belonging to already-deleted heap tuples would not
                 * be reclaimed by VACUUM.
                 */
                if toastrel_valueid_exists(toastrel, toast_pointer.va_valueid) {
                    /* Match, so short-circuit the data storage loop below */
                    data_todo = 0;
                }
            }
        }
        if toast_pointer.va_valueid == InvalidOid {
            /*
             * new value; must choose an OID that doesn't conflict in either
             * old or new toast table
             */
            loop {
                toast_pointer.va_valueid = GetNewOidWithIndex(
                    toastrel,
                    RelationGetRelid(*toastidxs.offset(validIndex as isize)),
                    1 as AttrNumber,
                );
                if !toastid_valueid_exists((*rel).rd_toastoid, toast_pointer.va_valueid) {
                    break;
                }
            }
        }
    }

    /*
     * Split up the item into chunks
     */
    while data_todo > 0 {
        let toasttup: HeapTuple;
        /* uninitialized in the C; every element is set before use */
        let mut t_values: [Datum; 3] = [0; 3];
        let mut t_isnull: [bool; 3] = [false; 3];
        let mut chunk_data = MaybeUninit::<chunk_data_union>::uninit();
        let chunk_size: int32;

        CHECK_FOR_INTERRUPTS();

        /*
         * Calculate the size of this chunk
         */
        /* Min(TOAST_MAX_CHUNK_SIZE, data_todo): compared and chosen in size_t */
        chunk_size = Min(TOAST_MAX_CHUNK_SIZE, data_todo as Size) as int32;

        /*
         * Build a tuple and store it
         */
        t_values[0] = ObjectIdGetDatum(toast_pointer.va_valueid);
        t_values[1] = Int32GetDatum(chunk_seq);
        chunk_seq = chunk_seq.wrapping_add(1);
        SET_VARSIZE(
            chunk_data.as_mut_ptr(),
            chunk_size.wrapping_add(VARHDRSZ) as Size,
        );
        memcpy(
            VARDATA(chunk_data.as_mut_ptr()) as *mut c_void,
            data_p as *const c_void,
            chunk_size as Size,
        );
        t_values[2] = PointerGetDatum(chunk_data.as_mut_ptr());

        toasttup = heap_form_tuple(toasttupDesc, t_values.as_ptr(), t_isnull.as_ptr());

        heap_insert(toastrel, toasttup, mycid, options, null_mut());

        /*
         * Create the index entry.  We cheat a little here by not using
         * FormIndexDatum: this relies on the knowledge that the index columns
         * are the same as the initial columns of the table for all the
         * indexes.  We also cheat by not providing an IndexInfo: this is okay
         * for now because btree doesn't need one, but we might have to be
         * more honest someday.
         *
         * Note also that there had better not be any user-created index on
         * the TOAST table, since we don't bother to update anything else.
         */
        let mut i: c_int = 0;
        while i < num_indexes {
            /* Only index relations marked as ready can be updated */
            if (*(**toastidxs.offset(i as isize)).rd_index).indisready {
                index_insert(
                    *toastidxs.offset(i as isize),
                    t_values.as_mut_ptr(),
                    t_isnull.as_mut_ptr(),
                    &raw mut (*toasttup).t_self,
                    toastrel,
                    if (*(**toastidxs.offset(i as isize)).rd_index).indisunique {
                        UNIQUE_CHECK_YES
                    } else {
                        UNIQUE_CHECK_NO
                    },
                    false,
                    null_mut(),
                );
            }
            i += 1;
        }

        /*
         * Free memory
         */
        heap_freetuple(toasttup);

        /*
         * Move on to next chunk
         */
        data_todo = data_todo.wrapping_sub(chunk_size);
        data_p = data_p.wrapping_offset(chunk_size as isize);
    }

    /*
     * Done - close toast relation and its indexes but keep the lock until
     * commit, so as a concurrent reindex done directly on the toast relation
     * would be able to wait for this transaction.
     */
    toast_close_indexes(toastidxs, num_indexes, NoLock as LOCKMODE);
    table_close(toastrel, NoLock as LOCKMODE);

    /*
     * Create the TOAST pointer value that we'll return
     */
    result = palloc(TOAST_POINTER_SIZE) as *mut varlena;
    SET_VARTAG_EXTERNAL(result, VARTAG_ONDISK);
    memcpy(
        VARDATA_EXTERNAL(result) as *mut c_void,
        &raw const toast_pointer as *const c_void,
        size_of::<varatt_external>(),
    );

    PointerGetDatum(result)
}

/* ----------
 * toast_delete_datum -
 *
 *	Delete a single external stored value.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_delete_datum(rel: Relation, value: Datum, is_speculative: bool) {
    let attr: *mut varlena = DatumGetPointer(value) as *mut varlena;
    let mut toast_pointer = MaybeUninit::<varatt_external>::uninit();
    let toastrel: Relation;
    let mut toastidxs: *mut Relation = null_mut();
    let mut toastkey = MaybeUninit::<ScanKeyData>::uninit();
    let toastscan: SysScanDesc;
    let mut toasttup: HeapTuple;
    let mut num_indexes: c_int = 0;
    let validIndex: c_int;

    let _ = rel;

    if !VARATT_IS_EXTERNAL_ONDISK(attr) {
        return;
    }

    /* Must copy to access aligned fields */
    VARATT_EXTERNAL_GET_POINTER(toast_pointer.as_mut_ptr(), attr);

    /*
     * Open the toast relation and its indexes
     */
    toastrel = table_open(
        (*toast_pointer.as_ptr()).va_toastrelid,
        RowExclusiveLock as LOCKMODE,
    );

    /* Fetch valid relation used for process */
    validIndex = toast_open_indexes(
        toastrel,
        RowExclusiveLock as LOCKMODE,
        &raw mut toastidxs,
        &raw mut num_indexes,
    );

    /*
     * Setup a scan key to find chunks with matching va_valueid
     */
    ScanKeyInit(
        toastkey.as_mut_ptr(),
        1 as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*toast_pointer.as_ptr()).va_valueid),
    );

    /*
     * Find all the chunks.  (We don't actually care whether we see them in
     * sequence or not, but since we've already locked the index we might as
     * well use systable_beginscan_ordered.)
     */
    toastscan = systable_beginscan_ordered(
        toastrel,
        *toastidxs.offset(validIndex as isize),
        get_toast_snapshot(),
        1,
        toastkey.as_mut_ptr(),
    );
    loop {
        toasttup = systable_getnext_ordered(toastscan, ForwardScanDirection);
        if toasttup.is_null() {
            break;
        }
        /*
         * Have a chunk, delete it
         */
        if is_speculative {
            heap_abort_speculative(toastrel, &raw mut (*toasttup).t_self);
        } else {
            simple_heap_delete(toastrel, &raw mut (*toasttup).t_self);
        }
    }

    /*
     * End scan and close relations but keep the lock until commit, so as a
     * concurrent reindex done directly on the toast relation would be able to
     * wait for this transaction.
     */
    systable_endscan_ordered(toastscan);
    toast_close_indexes(toastidxs, num_indexes, NoLock as LOCKMODE);
    table_close(toastrel, NoLock as LOCKMODE);
}

/* ----------
 * toastrel_valueid_exists -
 *
 *	Test whether a toast value with the given ID exists in the toast relation.
 *	For safety, we consider a value to exist if there are either live or dead
 *	toast rows with that ID; see notes for GetNewOidWithIndex().
 * ----------
 */
unsafe fn toastrel_valueid_exists(toastrel: Relation, valueid: Oid) -> bool {
    let mut result: bool = false;
    let mut toastkey = MaybeUninit::<ScanKeyData>::uninit();
    let toastscan: SysScanDesc;
    let mut num_indexes: c_int = 0;
    let validIndex: c_int;
    let mut toastidxs: *mut Relation = null_mut();

    /* Fetch a valid index relation */
    validIndex = toast_open_indexes(
        toastrel,
        RowExclusiveLock as LOCKMODE,
        &raw mut toastidxs,
        &raw mut num_indexes,
    );

    /*
     * Setup a scan key to find chunks with matching va_valueid
     */
    ScanKeyInit(
        toastkey.as_mut_ptr(),
        1 as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(valueid),
    );

    /*
     * Is there any such chunk?
     */
    toastscan = systable_beginscan(
        toastrel,
        RelationGetRelid(*toastidxs.offset(validIndex as isize)),
        true,
        SnapshotAny(),
        1,
        toastkey.as_mut_ptr(),
    );

    if !systable_getnext(toastscan).is_null() {
        result = true;
    }

    systable_endscan(toastscan);

    /* Clean up */
    toast_close_indexes(toastidxs, num_indexes, RowExclusiveLock as LOCKMODE);

    result
}

/* ----------
 * toastid_valueid_exists -
 *
 *	As above, but work from toast rel's OID not an open relation
 * ----------
 */
unsafe fn toastid_valueid_exists(toastrelid: Oid, valueid: Oid) -> bool {
    let result: bool;
    let toastrel: Relation;

    toastrel = table_open(toastrelid, AccessShareLock as LOCKMODE);

    result = toastrel_valueid_exists(toastrel, valueid);

    table_close(toastrel, AccessShareLock as LOCKMODE);

    result
}

/* ----------
 * toast_get_valid_index
 *
 *	Get OID of valid index associated to given toast relation. A toast
 *	relation can have only one valid index at the same time.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_get_valid_index(toastoid: Oid, lock: LOCKMODE) -> Oid {
    let mut num_indexes: c_int = 0;
    let validIndex: c_int;
    let validIndexOid: Oid;
    let mut toastidxs: *mut Relation = null_mut();
    let toastrel: Relation;

    /* Open the toast relation */
    toastrel = table_open(toastoid, lock);

    /* Look for the valid index of the toast relation */
    validIndex = toast_open_indexes(toastrel, lock, &raw mut toastidxs, &raw mut num_indexes);
    validIndexOid = RelationGetRelid(*toastidxs.offset(validIndex as isize));

    /* Close the toast relation and all its indexes */
    toast_close_indexes(toastidxs, num_indexes, NoLock as LOCKMODE);
    table_close(toastrel, NoLock as LOCKMODE);

    validIndexOid
}

/* ----------
 * toast_open_indexes
 *
 *	Get an array of the indexes associated to the given toast relation
 *	and return as well the position of the valid index used by the toast
 *	relation in this array. It is the responsibility of the caller of this
 *	function to close the indexes as well as free them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_open_indexes(
    toastrel: Relation,
    lock: LOCKMODE,
    toastidxs: *mut *mut Relation,
    num_indexes: *mut c_int,
) -> c_int {
    pg_func!(toast_open_indexes);
    let mut i: c_int = 0;
    let mut res: c_int = 0;
    let mut found: bool = false;
    let indexlist: *mut List;
    let mut lc: *mut ListCell;

    /* Get index list of the toast relation */
    indexlist = RelationGetIndexList(toastrel);
    Assert!(!indexlist.is_null());

    *num_indexes = list_length(indexlist);

    /* Open all the index relations */
    *toastidxs = palloc_array::<Relation>(*num_indexes as Size);
    foreach!(lc, indexlist, {
        *(*toastidxs).offset(i as isize) = index_open(lfirst_oid(lc), lock);
        i += 1;
    });

    /* Fetch the first valid index in list */
    i = 0;
    while i < *num_indexes {
        let toastidx: Relation = *(*toastidxs).offset(i as isize);

        if (*(*toastidx).rd_index).indisvalid {
            res = i;
            found = true;
            break;
        }
        i += 1;
    }

    /*
     * Free index list, not necessary anymore as relations are opened and a
     * valid index has been found.
     */
    list_free(indexlist);

    /*
     * The toast relation should have one valid index, so something is going
     * wrong if there is nothing.
     */
    if !found {
        elog!(
            ERROR,
            "no valid index found for toast relation with Oid %u",
            RelationGetRelid(toastrel)
        );
    }

    res
}

/* ----------
 * toast_close_indexes
 *
 *	Close an array of indexes for a toast relation and free it. This should
 *	be called for a set of indexes opened previously with toast_open_indexes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_close_indexes(
    toastidxs: *mut Relation,
    num_indexes: c_int,
    lock: LOCKMODE,
) {
    let mut i: c_int;

    /* Close relations and clean up things */
    i = 0;
    while i < num_indexes {
        index_close(*toastidxs.offset(i as isize), lock);
        i += 1;
    }
    pfree(toastidxs as *mut c_void);
}

/* ----------
 * get_toast_snapshot
 *
 *	Return the TOAST snapshot. Detoasting *must* happen in the same
 *	transaction that originally fetched the toast pointer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_toast_snapshot() -> Snapshot {
    pg_func!(get_toast_snapshot);
    /*
     * We cannot directly check that detoasting happens in the same
     * transaction that originally fetched the toast pointer, but at least
     * check that the session has some active snapshots. It might not if, for
     * example, a procedure fetches a toasted value into a local variable,
     * commits, and then tries to detoast the value. Such coding is unsafe,
     * because once we commit there is nothing to prevent the toast data from
     * being deleted. (This is not very much protection, because in many
     * scenarios the procedure would have already created a new transaction
     * snapshot, preventing us from detecting the problem. But it's better
     * than nothing.)
     */
    if !HaveRegisteredOrActiveSnapshot() {
        elog!(ERROR, "cannot fetch toast data without an active snapshot");
    }

    &raw mut SnapshotToastData
}
