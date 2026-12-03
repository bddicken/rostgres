/*
 * brin_tuple.c
 *		Method implementations for tuples in BRIN indexes.
 *
 * Intended usage is that code outside this file only deals with
 * BrinMemTuples, and convert to and from the on-disk representation through
 * functions in this file.
 *
 * NOTES
 *
 * A BRIN tuple is similar to a heap tuple, with a few key differences.  The
 * first interesting difference is that the tuple header is much simpler, only
 * containing its total length and a small area for flags.  Also, the stored
 * data does not match the relation tuple descriptor exactly: for each
 * attribute in the descriptor, the index tuple carries an arbitrary number
 * of values, depending on the opclass.
 *
 * Also, for each column of the index relation there are two null bits: one
 * (hasnulls) stores whether any tuple within the page range has that column
 * set to null; the other one (allnulls) stores whether the column values are
 * all null.  If allnulls is true, then the tuple data area does not contain
 * values for that column at all; whereas it does if the hasnulls is set.
 * Note the size of the null bitmask may not be the same as that of the
 * datum array.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/brin/brin_tuple.rs
 *
 * Ported from brin_tuple.c.
 */

use core::ffi::{c_char, c_int, c_long, c_void};
use core::mem::size_of;
use core::ptr::null;

use pg_sys::libc::{memcmp, memcpy};
use pg_sys::*;

pg_check_decl!(brin_form_tuple(_, _, _, _));
pg_check_decl!(brin_form_placeholder_tuple(_, _, _));
pg_check_decl!(brin_free_tuple(_));
pg_check_decl!(brin_copy_tuple(_, _, _, _));
pg_check_decl!(brin_tuples_equal(_, _, _, _));
pg_check_decl!(brin_new_memtuple(_));
pg_check_decl!(brin_memtuple_initialize(_, _));
pg_check_decl!(brin_deform_tuple(_, _, _));

/*
 * This enables de-toasting of index entries.  Needed until VACUUM is
 * smart enough to rebuild indexes from scratch.
 */
/* #define TOAST_INDEX_HACK: the code under it is ported unconditionally */

/* brdesc->bd_info[i] */
#[inline(always)]
unsafe fn bd_info(brdesc: *mut BrinDesc, i: c_int) -> *mut BrinOpcInfo {
    *((&raw mut (*brdesc).bd_info) as *mut *mut BrinOpcInfo).offset(i as isize)
}

/* info->oi_typcache[j] */
#[inline(always)]
unsafe fn oi_typcache(info: *mut BrinOpcInfo, j: c_int) -> *mut TypeCacheEntry {
    *((&raw mut (*info).oi_typcache) as *mut *mut TypeCacheEntry).offset(j as isize)
}

/* &tuple->bt_columns[keyno] */
#[inline(always)]
unsafe fn bt_columns(tuple: *mut BrinMemTuple, keyno: c_int) -> *mut BrinValues {
    ((&raw mut (*tuple).bt_columns) as *mut BrinValues).offset(keyno as isize)
}

/*
 * Return a tuple descriptor used for on-disk storage of BRIN tuples.
 */
unsafe fn brtuple_disk_tupdesc(brdesc: *mut BrinDesc) -> TupleDesc {
    /* We cache these in the BrinDesc */
    if (*brdesc).bd_disktdesc.is_null() {
        let mut i: c_int;
        let mut j: c_int;
        let mut attno: AttrNumber = 1;
        let tupdesc: TupleDesc;
        let oldcxt: MemoryContext;

        /* make sure it's in the bdesc's context */
        oldcxt = MemoryContextSwitchTo((*brdesc).bd_context);

        tupdesc = CreateTemplateTupleDesc((*brdesc).bd_totalstored);

        i = 0;
        while i < (*(*brdesc).bd_tupdesc).natts {
            j = 0;
            while j < (*bd_info(brdesc, i)).oi_nstored as c_int {
                /* attno++ */
                let this_attno = attno;
                attno = attno.wrapping_add(1);
                TupleDescInitEntry(
                    tupdesc,
                    this_attno,
                    null(),
                    (*oi_typcache(bd_info(brdesc, i), j)).type_id,
                    -1,
                    0,
                );
                j += 1;
            }
            i += 1;
        }

        MemoryContextSwitchTo(oldcxt);

        TupleDescFinalize(tupdesc);
        (*brdesc).bd_disktdesc = tupdesc;
    }

    (*brdesc).bd_disktdesc
}

/*
 * Generate a new on-disk tuple to be inserted in a BRIN index.
 *
 * See brin_form_placeholder_tuple if you touch this.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_form_tuple(
    brdesc: *mut BrinDesc,
    blkno: BlockNumber,
    tuple: *mut BrinMemTuple,
    size: *mut Size,
) -> *mut BrinTuple {
    let values: *mut Datum;
    let nulls: *mut bool;
    let mut anynulls: bool = false;
    let rettuple: *mut BrinTuple;
    let mut keyno: c_int;
    let mut idxattno: c_int;
    let mut phony_infomask: uint16 = 0;
    let phony_nullbitmap: *mut uint8;
    let mut len: Size;
    let hoff: Size;
    let data_len: Size;
    let mut i: c_int;

    /* #ifdef TOAST_INDEX_HACK */
    let untoasted_values: *mut Datum;
    let mut nuntoasted: c_int = 0;
    /* #endif */

    Assert!((*brdesc).bd_totalstored > 0);

    values = palloc_array::<Datum>((*brdesc).bd_totalstored as Size);
    nulls = palloc0_array::<bool>((*brdesc).bd_totalstored as Size);
    phony_nullbitmap = palloc_array::<uint8>(BITMAPLEN((*brdesc).bd_totalstored) as Size);

    /* #ifdef TOAST_INDEX_HACK */
    untoasted_values = palloc_array::<Datum>((*brdesc).bd_totalstored as Size);
    /* #endif */

    /*
     * Set up the values/nulls arrays for heap_fill_tuple
     */
    idxattno = 0;
    keyno = 0;
    while keyno < (*(*brdesc).bd_tupdesc).natts {
        let mut datumno: c_int;

        /*
         * "allnulls" is set when there's no nonnull value in any row in the
         * column; when this happens, there is no data to store.  Thus set the
         * nullable bits for all data elements of this column and we're done.
         */
        if (*bt_columns(tuple, keyno)).bv_allnulls {
            datumno = 0;
            while datumno < (*bd_info(brdesc, keyno)).oi_nstored as c_int {
                /* nulls[idxattno++] = true; idxattno is bounded by bd_totalstored */
                *nulls.offset(idxattno as isize) = true;
                idxattno += 1;
                datumno += 1;
            }
            anynulls = true;
            keyno += 1;
            continue;
        }

        /*
         * The "hasnulls" bit is set when there are some null values in the
         * data.  We still need to store a real value, but the presence of
         * this means we need a null bitmap.
         */
        if (*bt_columns(tuple, keyno)).bv_hasnulls {
            anynulls = true;
        }

        /* If needed, serialize the values before forming the on-disk tuple. */
        if (*bt_columns(tuple, keyno)).bv_serialize.is_some() {
            (*bt_columns(tuple, keyno)).bv_serialize.unwrap_unchecked()(
                brdesc,
                (*bt_columns(tuple, keyno)).bv_mem_value,
                (*bt_columns(tuple, keyno)).bv_values,
            );
        }

        /*
         * Now obtain the values of each stored datum.  Note that some values
         * might be toasted, and we cannot rely on the original heap values
         * sticking around forever, so we must detoast them.  Also try to
         * compress them.
         */
        datumno = 0;
        while datumno < (*bd_info(brdesc, keyno)).oi_nstored as c_int {
            let mut value: Datum = *(*bt_columns(tuple, keyno))
                .bv_values
                .offset(datumno as isize);

            /* #ifdef TOAST_INDEX_HACK */

            /* We must look at the stored type, not at the index descriptor. */
            let atttype: *mut TypeCacheEntry = oi_typcache(bd_info(brdesc, keyno), datumno);

            /* Do we need to free the value at the end? */
            let mut free_value: bool = false;

            /* For non-varlena types we don't need to do anything special */
            if (*atttype).typlen as c_int != -1 {
                /* values[idxattno++] = value; */
                *values.offset(idxattno as isize) = value;
                idxattno += 1;
                datumno += 1;
                continue;
            }

            /*
             * Do nothing if value is not of varlena type. We don't need to
             * care about NULL values here, thanks to bv_allnulls above.
             *
             * If value is stored EXTERNAL, must fetch it so we are not
             * depending on outside storage.
             *
             * XXX Is this actually true? Could it be that the summary is NULL
             * even for range with non-NULL data? E.g. degenerate bloom filter
             * may be thrown away, etc.
             */
            if VARATT_IS_EXTERNAL(DatumGetPointer(value)) {
                value =
                    PointerGetDatum(detoast_external_attr(DatumGetPointer(value) as *mut varlena));
                free_value = true;
            }

            /*
             * If value is above size target, and is of a compressible
             * datatype, try to compress it in-line.
             */
            if !VARATT_IS_EXTENDED(DatumGetPointer(value))
                && VARSIZE(DatumGetPointer(value)) > TOAST_INDEX_TARGET
                && ((*atttype).typstorage == TYPSTORAGE_EXTENDED as c_char
                    || (*atttype).typstorage == TYPSTORAGE_MAIN as c_char)
            {
                let cvalue: Datum;
                let compression: c_char;
                let att: Form_pg_attribute = TupleDescAttr((*brdesc).bd_tupdesc, keyno);

                /*
                 * If the BRIN summary and indexed attribute use the same data
                 * type and it has a valid compression method, we can use the
                 * same compression method. Otherwise we have to use the
                 * default method.
                 */
                if (*att).atttypid == (*atttype).type_id {
                    compression = (*att).attcompression;
                } else {
                    compression = InvalidCompressionMethod as c_char;
                }

                cvalue = toast_compress_datum(value, compression);

                if !DatumGetPointer(cvalue).is_null() {
                    /* successful compression */
                    if free_value {
                        pfree(DatumGetPointer(value));
                    }

                    value = cvalue;
                    free_value = true;
                }
            }

            /*
             * If we untoasted / compressed the value, we need to free it
             * after forming the index tuple.
             */
            if free_value {
                /* untoasted_values[nuntoasted++] = value; bounded by bd_totalstored */
                *untoasted_values.offset(nuntoasted as isize) = value;
                nuntoasted += 1;
            }

            /* #endif */

            /* values[idxattno++] = value; */
            *values.offset(idxattno as isize) = value;
            idxattno += 1;
            datumno += 1;
        }
        keyno += 1;
    }

    /* Assert we did not overrun temp arrays */
    Assert!(idxattno <= (*brdesc).bd_totalstored);

    /* compute total space needed */
    len = SizeOfBrinTuple;
    if anynulls {
        /*
         * We need a double-length bitmap on an on-disk BRIN index tuple; the
         * first half stores the "allnulls" bits, the second stores
         * "hasnulls".
         */
        /* the int from BITMAPLEN is converted to size_t */
        len = len.wrapping_add(BITMAPLEN((*(*brdesc).bd_tupdesc).natts.wrapping_mul(2)) as Size);
    }

    hoff = MAXALIGN(len);
    len = hoff;

    data_len = heap_compute_data_size(brtuple_disk_tupdesc(brdesc), values, nulls);
    len = len.wrapping_add(data_len);

    len = MAXALIGN(len);

    rettuple = palloc0(len) as *mut BrinTuple;
    (*rettuple).bt_blkno = blkno;
    /* the size_t is truncated to uint8 */
    (*rettuple).bt_info = hoff as uint8;

    /* Assert that hoff fits in the space available */
    Assert!(((*rettuple).bt_info as c_int & BRIN_OFFSET_MASK as c_int) as Size == hoff);

    /*
     * The infomask and null bitmap as computed by heap_fill_tuple are useless
     * to us.  However, that function will not accept a null infomask; and we
     * need to pass a valid null bitmap so that it will correctly skip
     * outputting null attributes in the data area.
     */
    heap_fill_tuple(
        brtuple_disk_tupdesc(brdesc),
        values,
        nulls,
        (rettuple as *mut c_char).wrapping_add(hoff),
        data_len,
        &raw mut phony_infomask,
        phony_nullbitmap,
    );

    /* done with these */
    pfree(values as *mut c_void);
    pfree(nulls as *mut c_void);
    pfree(phony_nullbitmap as *mut c_void);

    /* #ifdef TOAST_INDEX_HACK */
    i = 0;
    while i < nuntoasted {
        pfree(DatumGetPointer(*untoasted_values.offset(i as isize)));
        i += 1;
    }
    /* #endif */

    /*
     * Now fill in the real null bitmasks.  allnulls first.
     */
    if anynulls {
        let mut bitP: *mut uint8;
        let mut bitmask: c_int;

        /* uint8 |= int: computed in int, converted back to uint8 */
        (*rettuple).bt_info = ((*rettuple).bt_info as c_int | BRIN_NULLS_MASK as c_int) as uint8;

        /*
         * Note that we reverse the sense of null bits in this module: we
         * store a 1 for a null attribute rather than a 0.  So we must reverse
         * the sense of the att_isnull test in brin_deconstruct_tuple as well.
         */
        bitP =
            ((rettuple as *mut c_char).wrapping_add(SizeOfBrinTuple) as *mut uint8).wrapping_sub(1);
        bitmask = HIGHBIT as c_int;
        keyno = 0;
        while keyno < (*(*brdesc).bd_tupdesc).natts {
            if bitmask != HIGHBIT as c_int {
                bitmask <<= 1;
            } else {
                bitP = bitP.wrapping_add(1);
                *bitP = 0x0;
                bitmask = 1;
            }

            if !(*bt_columns(tuple, keyno)).bv_allnulls {
                keyno += 1;
                continue;
            }

            *bitP = (*bitP as c_int | bitmask) as uint8;
            keyno += 1;
        }
        /* hasnulls bits follow */
        keyno = 0;
        while keyno < (*(*brdesc).bd_tupdesc).natts {
            if bitmask != HIGHBIT as c_int {
                bitmask <<= 1;
            } else {
                bitP = bitP.wrapping_add(1);
                *bitP = 0x0;
                bitmask = 1;
            }

            if !(*bt_columns(tuple, keyno)).bv_hasnulls {
                keyno += 1;
                continue;
            }

            *bitP = (*bitP as c_int | bitmask) as uint8;
            keyno += 1;
        }
    }

    if (*tuple).bt_placeholder {
        (*rettuple).bt_info =
            ((*rettuple).bt_info as c_int | BRIN_PLACEHOLDER_MASK as c_int) as uint8;
    }

    if (*tuple).bt_empty_range {
        (*rettuple).bt_info =
            ((*rettuple).bt_info as c_int | BRIN_EMPTY_RANGE_MASK as c_int) as uint8;
    }

    *size = len;
    rettuple
}

/*
 * Generate a new on-disk tuple with no data values, marked as placeholder.
 *
 * This is a cut-down version of brin_form_tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_form_placeholder_tuple(
    brdesc: *mut BrinDesc,
    blkno: BlockNumber,
    size: *mut Size,
) -> *mut BrinTuple {
    let mut len: Size;
    let hoff: Size;
    let rettuple: *mut BrinTuple;
    let mut keyno: c_int;
    let mut bitP: *mut uint8;
    let mut bitmask: c_int;

    /* compute total space needed: always add nulls */
    len = SizeOfBrinTuple;
    len = len.wrapping_add(BITMAPLEN((*(*brdesc).bd_tupdesc).natts.wrapping_mul(2)) as Size);
    hoff = MAXALIGN(len);
    len = hoff;

    rettuple = palloc0(len) as *mut BrinTuple;
    (*rettuple).bt_blkno = blkno;
    (*rettuple).bt_info = hoff as uint8;
    (*rettuple).bt_info = ((*rettuple).bt_info as c_int
        | (BRIN_NULLS_MASK as c_int
            | BRIN_PLACEHOLDER_MASK as c_int
            | BRIN_EMPTY_RANGE_MASK as c_int)) as uint8;

    bitP = ((rettuple as *mut c_char).wrapping_add(SizeOfBrinTuple) as *mut uint8).wrapping_sub(1);
    bitmask = HIGHBIT as c_int;
    /* set allnulls true for all attributes */
    keyno = 0;
    while keyno < (*(*brdesc).bd_tupdesc).natts {
        if bitmask != HIGHBIT as c_int {
            bitmask <<= 1;
        } else {
            bitP = bitP.wrapping_add(1);
            *bitP = 0x0;
            bitmask = 1;
        }

        *bitP = (*bitP as c_int | bitmask) as uint8;
        keyno += 1;
    }
    /* no need to set hasnulls */

    *size = len;
    rettuple
}

/*
 * Free a tuple created by brin_form_tuple
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_free_tuple(tuple: *mut BrinTuple) {
    pfree(tuple as *mut c_void);
}

/*
 * Given a brin tuple of size len, create a copy of it.  If 'dest' is not
 * NULL, its size is destsz, and can be used as output buffer; if the tuple
 * to be copied does not fit, it is enlarged by repalloc, and the size is
 * updated to match.  This avoids palloc/free cycles when many brin tuples
 * are being processed in loops.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_copy_tuple(
    tuple: *mut BrinTuple,
    len: Size,
    mut dest: *mut BrinTuple,
    destsz: *mut Size,
) -> *mut BrinTuple {
    if destsz.is_null() || *destsz == 0 {
        dest = palloc(len) as *mut BrinTuple;
    } else if len > *destsz {
        dest = repalloc(dest as *mut c_void, len) as *mut BrinTuple;
        *destsz = len;
    }

    memcpy(dest as *mut c_void, tuple as *const c_void, len);

    dest
}

/*
 * Return whether two BrinTuples are bitwise identical.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_tuples_equal(
    a: *const BrinTuple,
    alen: Size,
    b: *const BrinTuple,
    blen: Size,
) -> bool {
    if alen != blen {
        return false;
    }
    if memcmp(a as *const c_void, b as *const c_void, alen) != 0 {
        return false;
    }
    true
}

/*
 * Create a new BrinMemTuple from scratch, and initialize it to an empty
 * state.
 *
 * Note: we don't provide any means to free a deformed tuple, so make sure to
 * use a temporary memory context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_new_memtuple(brdesc: *mut BrinDesc) -> *mut BrinMemTuple {
    let dtup: *mut BrinMemTuple;
    let basesize: c_long;

    /* computed in size_t, stored in a long */
    basesize =
        MAXALIGN(size_of::<BrinMemTuple>().wrapping_add(
            size_of::<BrinValues>().wrapping_mul((*(*brdesc).bd_tupdesc).natts as Size),
        )) as c_long;
    /* long + size_t is computed in size_t */
    dtup = palloc0(
        (basesize as Size)
            .wrapping_add(size_of::<Datum>().wrapping_mul((*brdesc).bd_totalstored as Size)),
    ) as *mut BrinMemTuple;

    (*dtup).bt_values = palloc_array::<Datum>((*brdesc).bd_totalstored as Size);
    (*dtup).bt_allnulls = palloc_array::<bool>((*(*brdesc).bd_tupdesc).natts as Size);
    (*dtup).bt_hasnulls = palloc_array::<bool>((*(*brdesc).bd_tupdesc).natts as Size);

    (*dtup).bt_empty_range = true;

    (*dtup).bt_context = AllocSetContextCreate(
        CurrentMemoryContext,
        c"brin dtuple",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    brin_memtuple_initialize(dtup, brdesc);

    dtup
}

/*
 * Reset a BrinMemTuple to initial state.  We return the same tuple, for
 * notational convenience.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_memtuple_initialize(
    dtuple: *mut BrinMemTuple,
    brdesc: *mut BrinDesc,
) -> *mut BrinMemTuple {
    let mut i: c_int;
    let mut currdatum: *mut c_char;

    MemoryContextReset((*dtuple).bt_context);

    currdatum =
        (dtuple as *mut c_char).wrapping_add(MAXALIGN(size_of::<BrinMemTuple>().wrapping_add(
            size_of::<BrinValues>().wrapping_mul((*(*brdesc).bd_tupdesc).natts as Size),
        )));
    i = 0;
    while i < (*(*brdesc).bd_tupdesc).natts {
        /* i + 1, an int, is converted to AttrNumber; i is below natts */
        (*bt_columns(dtuple, i)).bv_attno = (i + 1) as AttrNumber;
        (*bt_columns(dtuple, i)).bv_allnulls = true;
        (*bt_columns(dtuple, i)).bv_hasnulls = false;
        (*bt_columns(dtuple, i)).bv_values = currdatum as *mut Datum;

        (*bt_columns(dtuple, i)).bv_mem_value = PointerGetDatum(null::<c_void>());
        (*bt_columns(dtuple, i)).bv_serialize = None;
        (*bt_columns(dtuple, i)).bv_context = (*dtuple).bt_context;

        /* size_t * uint16 is computed in size_t */
        currdatum = currdatum.wrapping_add(
            size_of::<Datum>().wrapping_mul((*bd_info(brdesc, i)).oi_nstored as Size),
        );
        i += 1;
    }

    (*dtuple).bt_empty_range = true;

    dtuple
}

/*
 * Convert a BrinTuple back to a BrinMemTuple.  This is the reverse of
 * brin_form_tuple.
 *
 * As an optimization, the caller can pass a previously allocated 'dMemtuple'.
 * This avoids having to allocate it here, which can be useful when this
 * function is called many times in a loop.  It is caller's responsibility
 * that the given BrinMemTuple matches what we need here.
 *
 * Note we don't need the "on disk tupdesc" here; we rely on our own routine to
 * deconstruct the tuple from the on-disk format.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_deform_tuple(
    brdesc: *mut BrinDesc,
    tuple: *mut BrinTuple,
    dMemtuple: *mut BrinMemTuple,
) -> *mut BrinMemTuple {
    let dtup: *mut BrinMemTuple;
    let values: *mut Datum;
    let allnulls: *mut bool;
    let hasnulls: *mut bool;
    let tp: *mut c_char;
    let nullbits: *mut uint8;
    let mut keyno: c_int;
    let mut valueno: c_int;
    let oldcxt: MemoryContext;

    dtup = if !dMemtuple.is_null() {
        brin_memtuple_initialize(dMemtuple, brdesc)
    } else {
        brin_new_memtuple(brdesc)
    };

    if BrinTupleIsPlaceholder(tuple) {
        (*dtup).bt_placeholder = true;
    }

    /* ranges start as empty, depends on the BrinTuple */
    if !BrinTupleIsEmptyRange(tuple) {
        (*dtup).bt_empty_range = false;
    }

    (*dtup).bt_blkno = (*tuple).bt_blkno;

    values = (*dtup).bt_values;
    allnulls = (*dtup).bt_allnulls;
    hasnulls = (*dtup).bt_hasnulls;

    tp = (tuple as *mut c_char).wrapping_add(BrinTupleDataOffset(tuple));

    if BrinTupleHasNulls(tuple) {
        nullbits = (tuple as *mut c_char).wrapping_add(SizeOfBrinTuple) as *mut uint8;
    } else {
        nullbits = core::ptr::null_mut();
    }
    brin_deconstruct_tuple(
        brdesc,
        tp,
        nullbits,
        BrinTupleHasNulls(tuple),
        values,
        allnulls,
        hasnulls,
    );

    /*
     * Iterate to assign each of the values to the corresponding item in the
     * values array of each column.  The copies occur in the tuple's context.
     */
    oldcxt = MemoryContextSwitchTo((*dtup).bt_context);
    valueno = 0;
    keyno = 0;
    while keyno < (*(*brdesc).bd_tupdesc).natts {
        let mut i: c_int;

        if *allnulls.offset(keyno as isize) {
            /* valueno is bounded by bd_totalstored */
            valueno += (*bd_info(brdesc, keyno)).oi_nstored as c_int;
            keyno += 1;
            continue;
        }

        /*
         * We would like to skip datumCopy'ing the values datum in some cases,
         * caller permitting ...
         */
        i = 0;
        while i < (*bd_info(brdesc, keyno)).oi_nstored as c_int {
            /* values[valueno++] */
            let v: Datum = *values.offset(valueno as isize);
            valueno += 1;
            *(*bt_columns(dtup, keyno)).bv_values.offset(i as isize) = datumCopy(
                v,
                (*oi_typcache(bd_info(brdesc, keyno), i)).typbyval,
                (*oi_typcache(bd_info(brdesc, keyno), i)).typlen as c_int,
            );
            i += 1;
        }

        (*bt_columns(dtup, keyno)).bv_hasnulls = *hasnulls.offset(keyno as isize);
        (*bt_columns(dtup, keyno)).bv_allnulls = false;

        (*bt_columns(dtup, keyno)).bv_mem_value = PointerGetDatum(null::<c_void>());
        (*bt_columns(dtup, keyno)).bv_serialize = None;
        (*bt_columns(dtup, keyno)).bv_context = (*dtup).bt_context;
        keyno += 1;
    }

    MemoryContextSwitchTo(oldcxt);

    dtup
}

/*
 * brin_deconstruct_tuple
 *		Guts of attribute extraction from an on-disk BRIN tuple.
 *
 * Its arguments are:
 *	brdesc		BRIN descriptor for the stored tuple
 *	tp			pointer to the tuple data area
 *	nullbits	pointer to the tuple nulls bitmask
 *	nulls		"has nulls" bit in tuple infomask
 *	values		output values, array of size brdesc->bd_totalstored
 *	allnulls	output "allnulls", size brdesc->bd_tupdesc->natts
 *	hasnulls	output "hasnulls", size brdesc->bd_tupdesc->natts
 *
 * Output arrays must have been allocated by caller.
 */
#[inline(always)]
unsafe fn brin_deconstruct_tuple(
    brdesc: *mut BrinDesc,
    tp: *mut c_char,
    nullbits: *mut uint8,
    nulls: bool,
    values: *mut Datum,
    allnulls: *mut bool,
    hasnulls: *mut bool,
) {
    let mut attnum: c_int;
    let mut stored: c_int;
    let diskdsc: TupleDesc;
    let mut off: c_long;

    /*
     * First iterate to natts to obtain both null flags for each attribute.
     * Note that we reverse the sense of the att_isnull test, because we store
     * 1 for a null value (rather than a 1 for a not null value as is the
     * att_isnull convention used elsewhere.)  See brin_form_tuple.
     */
    attnum = 0;
    while attnum < (*(*brdesc).bd_tupdesc).natts {
        /*
         * the "all nulls" bit means that all values in the page range for
         * this column are nulls.  Therefore there are no values in the tuple
         * data area.
         */
        *allnulls.offset(attnum as isize) = nulls && !att_isnull(attnum, nullbits);

        /*
         * the "has nulls" bit means that some tuples have nulls, but others
         * have not-null values.  Therefore we know the tuple contains data
         * for this column.
         *
         * The hasnulls bits follow the allnulls bits in the same bitmask.
         */
        *hasnulls.offset(attnum as isize) =
            nulls && !att_isnull((*(*brdesc).bd_tupdesc).natts + attnum, nullbits);
        attnum += 1;
    }

    /*
     * Iterate to obtain each attribute's stored values.  Note that since we
     * may reuse attribute entries for more than one column, we cannot cache
     * offsets here.
     */
    diskdsc = brtuple_disk_tupdesc(brdesc);
    stored = 0;
    off = 0;
    attnum = 0;
    while attnum < (*(*brdesc).bd_tupdesc).natts {
        let mut datumno: c_int;

        if *allnulls.offset(attnum as isize) {
            /* stored is bounded by bd_totalstored */
            stored += (*bd_info(brdesc, attnum)).oi_nstored as c_int;
            attnum += 1;
            continue;
        }

        datumno = 0;
        while datumno < (*bd_info(brdesc, attnum)).oi_nstored as c_int {
            let thisatt: *mut CompactAttribute = TupleDescCompactAttr(diskdsc, stored);

            if (*thisatt).attlen as c_int == -1 {
                /* the uintptr_t result is stored in the long */
                off = att_pointer_alignby(
                    off as usize,
                    (*thisatt).attalignby as usize,
                    -1,
                    tp.wrapping_offset(off as isize),
                ) as c_long;
            } else {
                /* not varlena, so safe to use att_nominal_alignby */
                off = att_nominal_alignby(off as usize, (*thisatt).attalignby as usize) as c_long;
            }

            /* values[stored++] */
            *values.offset(stored as isize) = fetchatt(thisatt, tp.wrapping_offset(off as isize));
            stored += 1;

            /*
             * long + int16 is computed in long, long + Size in size_t; either
             * way the bits are those of the Size computation, stored back in
             * the long.
             */
            off = att_addlength_pointer(
                off as Size,
                (*thisatt).attlen as c_int,
                tp.wrapping_offset(off as isize),
            ) as c_long;
            datumno += 1;
        }
        attnum += 1;
    }
}
