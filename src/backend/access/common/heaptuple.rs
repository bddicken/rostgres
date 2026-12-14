/*-------------------------------------------------------------------------
 *
 * heaptuple.rs
 *	  This file contains heap tuple accessor and mutator routines, as well
 *	  as various tuple utilities.
 *
 * Some notes about varlenas and this code:
 *
 * Before Postgres 8.3 varlenas always had a 4-byte length header, and
 * therefore always needed 4-byte alignment (at least).  This wasted space
 * for short varlenas, for example CHAR(1) took 5 bytes and could need up to
 * 3 additional padding bytes for alignment.
 *
 * Now, a short varlena (up to 126 data bytes) is reduced to a 1-byte header
 * and we don't align it.  To hide this from datatype-specific functions that
 * don't want to deal with it, such a datum is considered "toasted" and will
 * be expanded back to the normal 4-byte-header format by pg_detoast_datum.
 * (In performance-critical code paths we can use pg_detoast_datum_packed
 * and the appropriate access macros to avoid that overhead.)  Note that this
 * conversion is performed directly in heap_form_tuple, without invoking
 * heaptoast.c.
 *
 * This change will break any code that assumes it needn't detoast values
 * that have been put into a tuple but never sent to disk.  Hopefully there
 * are few such places.
 *
 * Varlenas still have alignment INT (or DOUBLE) in pg_type/pg_attribute, since
 * that's the normal requirement for the untoasted format.  But we ignore that
 * for the 1-byte-header format.  This means that the actual start position
 * of a varlena datum may vary depending on which format it has.  To determine
 * what is stored, we have to require that alignment padding bytes be zero.
 * (Postgres actually has always zeroed them, but now it's required!)  Since
 * the first byte of a 1-byte-header varlena can never be zero, we can examine
 * the first byte after the previous datum to tell if it's a pad byte or the
 * start of a 1-byte-header varlena.
 *
 * Note that while formerly we could rely on the first varlena column of a
 * system catalog to be at the offset suggested by the C struct for the
 * catalog, this is now risky: it's only safe if the preceding field is
 * word-aligned, so that there will never be any padding.
 *
 * We don't pack varlenas whose attstorage is PLAIN, since the data type
 * isn't expecting to have to detoast values.  This is used in particular
 * by oidvector and int2vector, which are used in the system catalogs
 * and we'd like to still refer to them via C struct offsets.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/common/heaptuple.rs
 *
 * Ported from heaptuple.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, memcpy, memset, strlen};
use pg_sys::*;

pg_check_decl!(getmissingattr(_, _, _));
pg_check_decl!(heap_compute_data_size(_, _, _));
pg_check_decl!(heap_compute_data_size_ext(_, _, _, _));
pg_check_decl!(heap_fill_tuple(_, _, _, _, _, _, _));
pg_check_decl!(heap_attisnull(_, _, _));
pg_check_decl!(nocachegetattr(_, _, _));
pg_check_decl!(heap_getsysattr(_, _, _, _));
pg_check_decl!(heap_copytuple(_));
pg_check_decl!(heap_copytuple_with_tuple(_, _));
pg_check_decl!(minimal_expand_tuple(_, _));
pg_check_decl!(heap_expand_tuple(_, _));
pg_check_decl!(heap_copy_tuple_as_datum(_, _));
pg_check_decl!(heap_form_tuple(_, _, _));
pg_check_decl!(heap_modify_tuple(_, _, _, _, _));
pg_check_decl!(heap_modify_tuple_by_cols(_, _, _, _, _, _));
pg_check_decl!(heap_tuple_set_datum(_, _, _));
pg_check_decl!(heap_datum_update_type(_, _));
pg_check_decl!(heap_datum_check(_, _));
pg_check_decl!(DatumGetHeapTupleHeader(_));
pg_check_decl!(DatumGetHeapTupleHeaderExt(_, _));
pg_check_decl!(DatumGetHeapTupleHeaderCopy(_));
pg_check_decl!(heap_deform_tuple(_, _, _, _));
pg_check_decl!(heap_freetuple(_));
pg_check_decl!(heap_form_minimal_tuple(_, _, _, _));
pg_check_decl!(heap_free_minimal_tuple(_));
pg_check_decl!(heap_copy_minimal_tuple(_, _));
pg_check_decl!(heap_tuple_from_minimal_tuple(_));
pg_check_decl!(minimal_tuple_from_heap_tuple(_, _));
pg_check_decl!(varsize_any(_));

/*
 * Does att's datatype allow packing into the 1-byte-header varlena format?
 * While functions that use TupleDescAttr() and assign attstorage =
 * TYPSTORAGE_PLAIN cannot use packed varlena headers, functions that call
 * TupleDescInitEntry() use typeForm->typstorage (TYPSTORAGE_EXTENDED) and
 * can use packed varlena headers, e.g.:
 *     CREATE TABLE test(a VARCHAR(10000) STORAGE PLAIN);
 *     INSERT INTO test VALUES (repeat('A',10));
 * This can be verified with pageinspect.
 *
 * #define ATT_IS_PACKABLE(att) \
 *	((att)->attlen == -1 && (att)->attstorage != TYPSTORAGE_PLAIN)
 * (unused in the C)
 */
/* Use this if it's already known varlena */
/*
 * #define VARLENA_ATT_IS_PACKABLE(att) \
 *	((att)->attstorage != TYPSTORAGE_PLAIN)
 * (unused in the C)
 */

/* FormData_pg_attribute.attstorage != TYPSTORAGE_PLAIN and an attlen of -1 */
/*
 * #define COMPACT_ATTR_IS_PACKABLE(att) \
 *	((att)->attlen == -1 && (att)->attispackable)
 */
#[inline(always)]
unsafe fn COMPACT_ATTR_IS_PACKABLE(att: *const CompactAttribute) -> bool {
    (*att).attlen == -1 && CompactAttribute::attispackable_raw(att)
}

/* GUC variable */
#[unsafe(no_mangle)]
pub static mut composite_type_mismatch: c_int = COMPOSITE_TYPE_MISMATCH_ERROR as c_int;

/*
 * Setup for caching pass-by-ref missing attributes in a way that survives
 * tupleDesc destruction.
 */

#[repr(C)]
struct missing_cache_key {
    len: c_int,
    value: Datum,
}

/* sizeof and offsetof as the C compiler gives them (oracle headers) */
const _: () = {
    assert!(size_of::<missing_cache_key>() == 16);
    assert!(offset_of!(missing_cache_key, len) == 0);
    assert!(offset_of!(missing_cache_key, value) == 8);
};

static mut missing_cache: *mut HTAB = null_mut();

unsafe extern "C" fn missing_hash(key: *const c_void, keysize: Size) -> uint32 {
    let _ = keysize;
    let entry: *const missing_cache_key = key as *const missing_cache_key;

    hash_bytes(
        DatumGetPointer((*entry).value) as *const c_uchar,
        (*entry).len,
    )
}

unsafe extern "C" fn missing_match(
    key1: *const c_void,
    key2: *const c_void,
    keysize: Size,
) -> c_int {
    let _ = keysize;
    let entry1: *const missing_cache_key = key1 as *const missing_cache_key;
    let entry2: *const missing_cache_key = key2 as *const missing_cache_key;

    if (*entry1).len != (*entry2).len {
        return if (*entry1).len > (*entry2).len { 1 } else { -1 };
    }

    memcmp(
        DatumGetPointer((*entry1).value) as *const c_void,
        DatumGetPointer((*entry2).value) as *const c_void,
        (*entry1).len as Size,
    )
}

unsafe fn init_missing_cache() {
    /* uninitialized in the C */
    let mut hash_ctl: HASHCTL = MaybeUninit::zeroed().assume_init();

    hash_ctl.keysize = size_of::<missing_cache_key>();
    hash_ctl.entrysize = size_of::<missing_cache_key>();
    hash_ctl.hcxt = TopMemoryContext;
    hash_ctl.hash = Some(missing_hash);
    hash_ctl.match_ = Some(missing_match);
    missing_cache = hash_create(
        c"Missing Values Cache".as_ptr(),
        32,
        &raw mut hash_ctl,
        HASH_ELEM | HASH_CONTEXT | HASH_FUNCTION | HASH_COMPARE,
    );
}

/* ----------------------------------------------------------------
 *						misc support routines
 * ----------------------------------------------------------------
 */

/*
 * Return the missing value of an attribute, or NULL if there isn't one.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getmissingattr(
    tupleDesc: TupleDesc,
    attnum: c_int,
    isnull: *mut bool,
) -> Datum {
    let att: *mut CompactAttribute;

    Assert!(attnum <= (*tupleDesc).natts);
    Assert!(attnum > 0);

    att = TupleDescCompactAttr(tupleDesc, attnum - 1);

    if CompactAttribute::atthasmissing_raw(att) {
        let attrmiss: *mut AttrMissing;

        Assert!(!(*tupleDesc).constr.is_null());
        Assert!(!(*(*tupleDesc).constr).missing.is_null());

        attrmiss = (*(*tupleDesc).constr).missing.offset((attnum - 1) as isize);

        if (*attrmiss).am_present {
            /* uninitialized in the C */
            let mut key: missing_cache_key = MaybeUninit::zeroed().assume_init();
            let entry: *mut missing_cache_key;
            let mut found: bool = false;
            let oldctx: MemoryContext;

            *isnull = false;

            /* no  need to cache by-value attributes */
            if (*att).attbyval {
                return (*attrmiss).am_value;
            }

            /* set up cache if required */
            if missing_cache.is_null() {
                init_missing_cache();
            }

            /* check if there's a cache entry */
            Assert!((*att).attlen > 0 || (*att).attlen == -1);
            if (*att).attlen > 0 {
                key.len = (*att).attlen as c_int;
            } else {
                key.len = VARSIZE_ANY(DatumGetPointer((*attrmiss).am_value)) as c_int;
            }
            key.value = (*attrmiss).am_value;

            entry = hash_search(
                missing_cache,
                &raw const key as *const c_void,
                HASH_ENTER,
                &raw mut found,
            ) as *mut missing_cache_key;

            if !found {
                /* cache miss, so we need a non-transient copy of the datum */
                oldctx = MemoryContextSwitchTo(TopMemoryContext);
                (*entry).value = datumCopy((*attrmiss).am_value, false, (*att).attlen as c_int);
                MemoryContextSwitchTo(oldctx);
            }

            return (*entry).value;
        }
    }

    *isnull = true;
    PointerGetDatum(null_mut::<c_void>())
}

/*
 * heap_compute_data_size
 *		Determine size of the data area of a tuple to be constructed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_compute_data_size(
    tupleDesc: TupleDesc,
    values: *const Datum,
    isnull: *const bool,
) -> Size {
    heap_compute_data_size_ext(tupleDesc, values, isnull, false)
}

/*
 * heap_compute_data_size_ext
 *		Determine size of the data area of a tuple to be constructed,
 *		potentially over MaxAllocSize
 *
 * If allow_huge is false, then we raise an error if any intermediate
 * result goes beyond MaxAllocSize; in 32-bit architectures we also
 * do that when the result of an addition overflows Size (which is 32-bit)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_compute_data_size_ext(
    tupleDesc: TupleDesc,
    values: *const Datum,
    isnull: *const bool,
    allow_huge: bool,
) -> Size {
    let mut hasnull: bool = false;

    compute_data_size_inline(tupleDesc, values, isnull, allow_huge, &raw mut hasnull)
}

/*
 * PERF: the body of heap_compute_data_size_ext, inlined into the functions
 * that form tuples, and telling them as well whether any attribute is NULL.
 * 19.0's heap_form_tuple and heap_form_minimal_tuple scan isnull[] for a
 * NULL first and call heap_compute_data_size next, which reads isnull[] a
 * second time; *hasnull is set here exactly when that first scan would have
 * found a NULL (nothing between the two can raise an error or change
 * isnull[]).  Fixed-width attributes, which can be neither packable nor
 * expanded, are tested for first; they take the third branch of the C,
 * TYPEALIGN then an overflow-checked add of attlen, as below.  The order of
 * the attributes, the arithmetic and the error are those of the C.
 */
#[inline(always)]
unsafe fn compute_data_size_inline(
    tupleDesc: TupleDesc,
    values: *const Datum,
    isnull: *const bool,
    allow_huge: bool,
    hasnull: *mut bool,
) -> Size {
    /* the error below reports the C's function */
    pg_func!(heap_compute_data_size_ext);
    let mut data_length: Size = 0;
    let numberOfAttributes: c_int = (*tupleDesc).natts;

    let mut i: usize = 0;
    while i < numberOfAttributes as usize {
        let val: Datum;
        let atti: *const CompactAttribute;
        let attlen: int16;
        let ovfl: bool;

        if *isnull.add(i) {
            *hasnull = true;
            i += 1;
            continue;
        }

        val = *values.add(i);
        atti = TupleDescCompactAttr(tupleDesc, i as c_int);
        attlen = (*atti).attlen;

        if attlen > 0 {
            /*
             * att_datum_alignby with attlen != -1, then
             * att_addlength_datum_overflow with attlen > 0
             */
            data_length = TYPEALIGN((*atti).attalignby as usize, data_length);
            ovfl = pg_add_size_overflow(data_length, attlen as Size, &raw mut data_length);
        } else if COMPACT_ATTR_IS_PACKABLE(atti) && VARATT_CAN_MAKE_SHORT(DatumGetPointer(val)) {
            /*
             * we're anticipating converting to a short varlena header, so
             * adjust length and don't count any alignment
             */
            ovfl = pg_add_size_overflow(
                data_length,
                VARATT_CONVERTED_SHORT_SIZE(DatumGetPointer(val)),
                &raw mut data_length,
            );
        } else if attlen == -1 && VARATT_IS_EXTERNAL_EXPANDED(DatumGetPointer(val)) {
            /*
             * we want to flatten the expanded value so that the constructed
             * tuple doesn't depend on it
             */
            data_length = att_nominal_alignby(data_length, (*atti).attalignby as usize);
            ovfl = pg_add_size_overflow(
                data_length,
                EOH_get_flat_size(DatumGetEOHP(val)),
                &raw mut data_length,
            );
        } else {
            let mut o: bool = false; /* uninitialized in the C */

            data_length = att_datum_alignby(
                data_length,
                (*atti).attalignby as usize,
                attlen as c_int,
                val,
            );
            data_length = att_addlength_datum_overflow(data_length, attlen, val, &raw mut o);
            ovfl = o;
        }

        /*
         * Unless caller allows huge values, prevent going beyond the palloc
         * limit.  In cases where caller does allow huge values, we can't
         * trust the AllocSizeIsValid() test alone on 32-bit platforms, which
         * is why we use overflow-detecting addition above.
         */
        if ovfl || (!allow_huge && !AllocSizeIsValid(data_length)) {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("tuple is too big")
            );
        }
        i += 1;
    }

    data_length
}

/*
 * Per-attribute helper for heap_fill_tuple and other routines building tuples.
 *
 * Fill in either a data value or a bit in the null bitmask
 */
#[inline(always)]
unsafe fn fill_val(
    att: *mut CompactAttribute,
    bit: *mut *mut uint8,
    bitmask: *mut c_int,
    dataP: *mut *mut c_char,
    infomask: *mut uint16,
    datum: Datum,
    isnull: bool,
) {
    let data_length: Size;
    let mut data: *mut c_char = *dataP;

    /*
     * If we're building a null bitmap, set the appropriate bit for the
     * current column value here.
     */
    if !bit.is_null() {
        if *bitmask != HIGHBIT {
            *bitmask <<= 1;
        } else {
            *bit = (*bit).wrapping_add(1);
            **bit = 0x0;
            *bitmask = 1;
        }

        if isnull {
            *infomask = (*infomask as c_int | HEAP_HASNULL) as uint16;
            return;
        }

        **bit = (**bit as c_int | *bitmask) as uint8;
    }

    /*
     * XXX we use the att_nominal_alignby macro on the pointer value itself,
     * not on an offset.  This is a bit of a hack.
     */
    if (*att).attbyval {
        /* pass-by-value */
        data = data.with_addr(att_nominal_alignby(data.addr(), (*att).attalignby as usize));
        store_att_byval(data, datum, (*att).attlen as c_int);
        data_length = (*att).attlen as Size;
    } else if (*att).attlen == -1 {
        /* varlena */
        let val: Pointer = DatumGetPointer(datum);

        *infomask = (*infomask as c_int | HEAP_HASVARWIDTH) as uint16;
        if VARATT_IS_EXTERNAL(val) {
            if VARATT_IS_EXTERNAL_EXPANDED(val) {
                /*
                 * we want to flatten the expanded value so that the
                 * constructed tuple doesn't depend on it
                 */
                let eoh: *mut ExpandedObjectHeader = DatumGetEOHP(datum);

                data = data.with_addr(att_nominal_alignby(data.addr(), (*att).attalignby as usize));
                data_length = EOH_get_flat_size(eoh);
                EOH_flatten_into(eoh, data as *mut c_void, data_length);
            } else {
                *infomask = (*infomask as c_int | HEAP_HASEXTERNAL) as uint16;
                /* no alignment, since it's short by definition */
                data_length = VARSIZE_EXTERNAL(val);
                memcpy(data as *mut c_void, val as *const c_void, data_length);
            }
        } else if VARATT_IS_SHORT(val) {
            /* no alignment for short varlenas */
            data_length = VARSIZE_SHORT(val);
            memcpy(data as *mut c_void, val as *const c_void, data_length);
        } else if CompactAttribute::attispackable_raw(att) && VARATT_CAN_MAKE_SHORT(val) {
            /* convert to short varlena -- no alignment */
            data_length = VARATT_CONVERTED_SHORT_SIZE(val);
            SET_VARSIZE_SHORT(data, data_length);
            memcpy(
                data.wrapping_add(1) as *mut c_void,
                VARDATA(val) as *const c_void,
                data_length.wrapping_sub(1),
            );
        } else {
            /* full 4-byte header varlena */
            data = data.with_addr(att_nominal_alignby(data.addr(), (*att).attalignby as usize));
            data_length = VARSIZE(val);
            memcpy(data as *mut c_void, val as *const c_void, data_length);
        }
    } else if (*att).attlen == -2 {
        /* cstring ... never needs alignment */
        *infomask = (*infomask as c_int | HEAP_HASVARWIDTH) as uint16;
        Assert!((*att).attalignby as usize == size_of::<c_char>());
        data_length = strlen(DatumGetCString(datum)).wrapping_add(1);
        memcpy(
            data as *mut c_void,
            DatumGetPointer(datum) as *const c_void,
            data_length,
        );
    } else {
        /* fixed-length pass-by-reference */
        data = data.with_addr(att_nominal_alignby(data.addr(), (*att).attalignby as usize));
        Assert!((*att).attlen > 0);
        data_length = (*att).attlen as Size;
        memcpy(
            data as *mut c_void,
            DatumGetPointer(datum) as *const c_void,
            data_length,
        );
    }

    data = data.wrapping_add(data_length);
    *dataP = data;
}

/*
 * PERF: zero the alignment padding between the end of the previous datum
 * and the aligned start of the next, [from, to).  19.0 has the whole tuple
 * zeroed by palloc0 before heap_fill_tuple writes into it; the forming
 * functions below allocate with palloc and zero only what the fill does not
 * write: the header, these gaps, and (see fill_tuple_data) any remainder.
 * A gap is shorter than the largest alignment, 8 bytes (typalign_to_alignby
 * gives 1, 2, 4 or 8); anything longer is left to memset.
 */
#[inline(always)]
unsafe fn zero_gap(from: *mut c_char, to: *mut c_char) {
    let gap: usize = to.addr().wrapping_sub(from.addr());

    if gap == 0 {
        return;
    }
    if unlikely(gap >= 8) {
        memset(from as *mut c_void, 0, gap);
        return;
    }

    let mut p: *mut c_char = from;

    if gap & 1 != 0 {
        *p = 0;
        p = p.wrapping_add(1);
    }
    if gap & 2 != 0 {
        p.cast::<uint16>().write_unaligned(0);
        p = p.wrapping_add(2);
    }
    if gap & 4 != 0 {
        p.cast::<uint32>().write_unaligned(0);
    }
}

/*
 * PERF: zero 'len' bytes at 'p', for the header of a tuple being formed.
 * 'len' is at least 'min', a constant, so the stores for the first 'min'
 * bytes are emitted inline rather than through memset; the rest, if any,
 * goes to memset.
 */
#[inline(always)]
unsafe fn zero_header(p: *mut c_char, len: usize, min: usize) {
    let mut i: usize = 0;

    Assert!(len >= min);
    while i + 8 <= min {
        p.wrapping_add(i).cast::<uint64>().write_unaligned(0);
        i += 8;
    }
    while i < min {
        *p.wrapping_add(i) = 0;
        i += 1;
    }
    if unlikely(len > min) {
        memset(p.wrapping_add(min) as *mut c_void, 0, len - min);
    }
}

/*
 * PERF: heap_fill_tuple's loop over fill_val, for memory that has not been
 * zeroed.  It writes the same bytes as 19.0's fill_val does into zeroed
 * memory, and zeroes the bytes fill_val leaves untouched: the alignment
 * padding before an aligned datum (zero_gap), the area an expanded object is
 * flattened into (EOH_flatten_into may rely on it being zeroed, as it is in
 * 19.0), and whatever lies between the last datum and 'end' (nothing, when
 * the size came from heap_compute_data_size, as it always does in 19.0).
 * Every byte of the null bitmap is written, as fill_val writes each byte as
 * it reaches it (0, then the bits of the non-null attributes).
 *
 * BITMAP is fill_val's `bit != NULL`: without a bitmap, isnull[] is not
 * read and every attribute is stored, as in the C.  ZEROED says the caller
 * zeroed the area, as heap_fill_tuple's callers must: then the remainder is
 * left alone (heap_fill_tuple's data_size is only asserted on in 19.0, and
 * a caller's wrong value must not make us write).  The infomask bits are
 * collected in a local and stored once.  The test of attbyval comes first,
 * as in fill_val.
 */
#[inline(always)]
unsafe fn fill_tuple_data<const BITMAP: bool, const ZEROED: bool>(
    tupleDesc: TupleDesc,
    values: *const Datum,
    isnull: *const bool,
    mut data: *mut c_char,
    end: *mut c_char,
    infomask: *mut uint16,
    bit: *mut uint8,
) {
    /* errors from the helpers below report the C's function */
    pg_func!(heap_fill_tuple);
    let numberOfAttributes: usize = (*tupleDesc).natts as usize;
    let mut flags: c_int = 0;
    let mut i: usize = 0;

    while i < numberOfAttributes {
        let att: *const CompactAttribute = TupleDescCompactAttr(tupleDesc, i as c_int);
        let datum: Datum;
        let data_length: Size;

        if BITMAP {
            let bp: *mut uint8 = bit.add(i >> 3);

            if i & 7 == 0 {
                *bp = 0x0;
            }
            if *isnull.add(i) {
                flags |= HEAP_HASNULL;
                i += 1;
                continue;
            }
            *bp |= (1 << (i & 7)) as uint8;
        }

        datum = *values.add(i);

        if (*att).attbyval {
            /* pass-by-value */
            let aligned: *mut c_char =
                data.with_addr(att_nominal_alignby(data.addr(), (*att).attalignby as usize));

            zero_gap(data, aligned);
            data = aligned;
            store_att_byval(data, datum, (*att).attlen as c_int);
            data_length = (*att).attlen as Size;
        } else if (*att).attlen == -1 {
            /* varlena */
            let val: Pointer = DatumGetPointer(datum);

            flags |= HEAP_HASVARWIDTH;
            if VARATT_IS_EXTERNAL(val) {
                if VARATT_IS_EXTERNAL_EXPANDED(val) {
                    /*
                     * we want to flatten the expanded value so that the
                     * constructed tuple doesn't depend on it
                     */
                    let eoh: *mut ExpandedObjectHeader = DatumGetEOHP(datum);
                    let aligned: *mut c_char = data
                        .with_addr(att_nominal_alignby(data.addr(), (*att).attalignby as usize));

                    zero_gap(data, aligned);
                    data = aligned;
                    data_length = EOH_get_flat_size(eoh);
                    memset(data as *mut c_void, 0, data_length);
                    EOH_flatten_into(eoh, data as *mut c_void, data_length);
                } else {
                    flags |= HEAP_HASEXTERNAL;
                    /* no alignment, since it's short by definition */
                    data_length = VARSIZE_EXTERNAL(val);
                    memcpy(data as *mut c_void, val as *const c_void, data_length);
                }
            } else if VARATT_IS_SHORT(val) {
                /* no alignment for short varlenas */
                data_length = VARSIZE_SHORT(val);
                memcpy(data as *mut c_void, val as *const c_void, data_length);
            } else if CompactAttribute::attispackable_raw(att) && VARATT_CAN_MAKE_SHORT(val) {
                /* convert to short varlena -- no alignment */
                data_length = VARATT_CONVERTED_SHORT_SIZE(val);
                SET_VARSIZE_SHORT(data, data_length);
                memcpy(
                    data.wrapping_add(1) as *mut c_void,
                    VARDATA(val) as *const c_void,
                    data_length.wrapping_sub(1),
                );
            } else {
                /* full 4-byte header varlena */
                let aligned: *mut c_char =
                    data.with_addr(att_nominal_alignby(data.addr(), (*att).attalignby as usize));

                zero_gap(data, aligned);
                data = aligned;
                data_length = VARSIZE(val);
                memcpy(data as *mut c_void, val as *const c_void, data_length);
            }
        } else if (*att).attlen == -2 {
            /* cstring ... never needs alignment */
            flags |= HEAP_HASVARWIDTH;
            Assert!((*att).attalignby as usize == size_of::<c_char>());
            data_length = strlen(DatumGetCString(datum)).wrapping_add(1);
            memcpy(
                data as *mut c_void,
                DatumGetPointer(datum) as *const c_void,
                data_length,
            );
        } else {
            /* fixed-length pass-by-reference */
            let aligned: *mut c_char =
                data.with_addr(att_nominal_alignby(data.addr(), (*att).attalignby as usize));

            zero_gap(data, aligned);
            data = aligned;
            Assert!((*att).attlen > 0);
            data_length = (*att).attlen as Size;
            memcpy(
                data as *mut c_void,
                DatumGetPointer(datum) as *const c_void,
                data_length,
            );
        }

        data = data.wrapping_add(data_length);
        i += 1;
    }

    *infomask = ((*infomask as c_int & !(HEAP_HASNULL | HEAP_HASVARWIDTH | HEAP_HASEXTERNAL))
        | flags) as uint16;

    Assert!(data == end);
    if !ZEROED && unlikely(data < end) {
        memset(data as *mut c_void, 0, end.addr() - data.addr());
    }
}

/*
 * heap_fill_tuple
 *		Load data portion of a tuple from values/isnull arrays
 *
 * We also fill the null bitmap (if any) and set the infomask bits
 * that reflect the tuple's data contents.
 *
 * NOTE: it is now REQUIRED that the caller have pre-zeroed the data area.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_fill_tuple(
    tupleDesc: TupleDesc,
    values: *const Datum,
    isnull: *const bool,
    mut data: *mut c_char,
    data_size: Size,
    infomask: *mut uint16,
    bit: *mut uint8,
) {
    let mut bitP: *mut uint8;
    let mut bitmask: c_int;
    let mut i: c_int;
    let numberOfAttributes: c_int = (*tupleDesc).natts;

    /* #ifdef USE_ASSERT_CHECKING: declared in every build, read only by the Assert */
    let start: *mut c_char = data;

    if !bit.is_null() {
        /* &bit[-1] */
        bitP = bit.wrapping_sub(1);
        bitmask = HIGHBIT;
    } else {
        /* just to keep compiler quiet */
        bitP = null_mut();
        bitmask = 0;
    }

    /*
     * PERF: with both arrays given, which is every caller in core, the loop
     * is fill_tuple_data's, specialised for the presence of a bitmap.  It
     * writes the same bytes into the caller's zeroed area.
     */
    if likely(!values.is_null() && !isnull.is_null()) {
        let end: *mut c_char = data.wrapping_add(data_size);

        if !bit.is_null() {
            fill_tuple_data::<true, true>(tupleDesc, values, isnull, data, end, infomask, bit);
        } else {
            fill_tuple_data::<false, true>(tupleDesc, values, isnull, data, end, infomask, bit);
        }
        return;
    }

    *infomask =
        (*infomask as c_int & !(HEAP_HASNULL | HEAP_HASVARWIDTH | HEAP_HASEXTERNAL)) as uint16;

    i = 0;
    while i < numberOfAttributes {
        let attr: *mut CompactAttribute = TupleDescCompactAttr(tupleDesc, i);

        fill_val(
            attr,
            if !bitP.is_null() {
                &raw mut bitP
            } else {
                null_mut()
            },
            &raw mut bitmask,
            &raw mut data,
            infomask,
            if !values.is_null() {
                *values.offset(i as isize)
            } else {
                PointerGetDatum(null_mut::<c_void>())
            },
            if !isnull.is_null() {
                *isnull.offset(i as isize)
            } else {
                true
            },
        );
        i += 1;
    }

    Assert!(data.addr().wrapping_sub(start.addr()) == data_size);
}

/* ----------------------------------------------------------------
 *						heap tuple interface
 * ----------------------------------------------------------------
 */

/* ----------------
 *		heap_attisnull	- returns true iff tuple attribute is not present
 * ----------------
 */
#[allow(clippy::needless_bool)] /* the C's if/else */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_attisnull(
    tup: HeapTuple,
    attnum: c_int,
    tupleDesc: TupleDesc,
) -> bool {
    pg_func!(heap_attisnull);
    /*
     * We allow a NULL tupledesc for relations not expected to have missing
     * values, such as catalog relations and indexes.
     */
    Assert!(tupleDesc.is_null() || attnum <= (*tupleDesc).natts);
    if attnum > HeapTupleHeaderGetNatts((*tup).t_data) {
        if !tupleDesc.is_null()
            && CompactAttribute::atthasmissing_raw(TupleDescCompactAttr(tupleDesc, attnum - 1))
        {
            return false;
        } else {
            return true;
        }
    }

    if attnum > 0 {
        if HeapTupleNoNulls(tup) {
            return false;
        }
        return att_isnull(
            attnum - 1,
            (&raw const (*(*tup).t_data).t_bits).cast::<uint8>(),
        );
    }

    match attnum {
        TableOidAttributeNumber
        | SelfItemPointerAttributeNumber
        | MinTransactionIdAttributeNumber
        | MinCommandIdAttributeNumber
        | MaxTransactionIdAttributeNumber
        | MaxCommandIdAttributeNumber => { /* these are never null */ }

        _ => {
            elog!(ERROR, "invalid attnum: %d", attnum);
        }
    }

    false
}

/* ----------------
 *		nocachegetattr
 *
 *		This only gets called from fastgetattr(), in cases where we
 *		can't use the attcacheoff and the value is not null.
 *
 *		NOTE: if you need to change this code, see also heap_deform_tuple.
 *		Also see nocache_index_getattr, which is the same code for index
 *		tuples.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nocachegetattr(
    tup: HeapTuple,
    mut attnum: c_int,
    tupleDesc: TupleDesc,
) -> Datum {
    let mut cattr: *mut CompactAttribute;
    let td: HeapTupleHeader = (*tup).t_data;
    let tp: *mut c_char; /* ptr to data part of tuple */
    let bp: *mut uint8 = (&raw mut (*td).t_bits).cast::<uint8>(); /* ptr to null bitmap in tuple */
    let mut off: Size; /* current offset within data */
    let startAttr: c_int;
    let firstNullAttr: c_int;
    let mut i: c_int;
    let hasnulls: bool = HeapTupleHasNulls(tup);

    /*
     * It shouldn't be possible to allocate overlength tuples, so it's not
     * possible to get in wraparound problems in the arithmetic below.
     */
    Assert!(AllocSizeIsValid((*tup).t_len as Size));

    /* Did someone forget to call TupleDescFinalize()? */
    Assert!((*tupleDesc).firstNonCachedOffsetAttr >= 0);

    attnum = attnum.wrapping_sub(1);

    /*
     * To minimize the number of attributes we need to look at, start walking
     * the tuple at the attribute with the highest attcacheoff prior to attnum
     * or the first NULL attribute prior to attnum, whichever comes first.
     */
    if hasnulls {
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
        startAttr = Min(
            (*tupleDesc).firstNonCachedOffsetAttr.wrapping_sub(1),
            firstNullAttr - 1,
        );
        off = (*TupleDescCompactAttr(tupleDesc, startAttr)).attcacheoff as Size;
    } else {
        /* Otherwise, start at the beginning... */
        startAttr = 0;
        off = 0;
    }

    tp = (td as *mut c_char).wrapping_add((*td).t_hoff as usize);

    /*
     * Calculate 'off' up to the first NULL attr.  We use two cheaper loops
     * when the tuple has no variable-width columns.  When variable-width
     * columns exists, we use att_addlength_pointer() to move the offset
     * beyond the current attribute.
     */
    if !HeapTupleHasVarWidth(tup) {
        i = startAttr;
        while i < firstNullAttr {
            cattr = TupleDescCompactAttr(tupleDesc, i);

            off = att_nominal_alignby(off, (*cattr).attalignby as usize);
            off = off.wrapping_add((*cattr).attlen as Size);
            i += 1;
        }

        while i < attnum {
            if att_isnull(i, bp) {
                i += 1;
                continue;
            }

            cattr = TupleDescCompactAttr(tupleDesc, i);

            off = att_nominal_alignby(off, (*cattr).attalignby as usize);
            off = off.wrapping_add((*cattr).attlen as Size);
            i += 1;
        }
    } else {
        i = startAttr;
        while i < firstNullAttr {
            let attlen: c_int;

            cattr = TupleDescCompactAttr(tupleDesc, i);
            attlen = (*cattr).attlen as c_int;
            off = att_pointer_alignby(
                off,
                (*cattr).attalignby as usize,
                attlen,
                tp.wrapping_add(off),
            );
            off = att_addlength_pointer(off, attlen, tp.wrapping_add(off));
            i += 1;
        }

        while i < attnum {
            let attlen: c_int;

            if att_isnull(i, bp) {
                i += 1;
                continue;
            }

            cattr = TupleDescCompactAttr(tupleDesc, i);
            attlen = (*cattr).attlen as c_int;
            off = att_pointer_alignby(
                off,
                (*cattr).attalignby as usize,
                attlen,
                tp.wrapping_add(off),
            );
            off = att_addlength_pointer(off, attlen, tp.wrapping_add(off));
            i += 1;
        }
    }

    cattr = TupleDescCompactAttr(tupleDesc, attnum);
    off = att_pointer_alignby(
        off,
        (*cattr).attalignby as usize,
        (*cattr).attlen as c_int,
        tp.wrapping_add(off),
    );

    fetchatt(cattr, tp.wrapping_add(off))
}

/* ----------------
 *		heap_getsysattr
 *
 *		Fetch the value of a system attribute for a tuple.
 *
 * This is a support routine for heap_getattr().  The function has already
 * determined that the attnum refers to a system attribute.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_getsysattr(
    tup: HeapTuple,
    attnum: c_int,
    tupleDesc: TupleDesc,
    isnull: *mut bool,
) -> Datum {
    pg_func!(heap_getsysattr);
    let _ = tupleDesc;
    let result: Datum;

    Assert!(!tup.is_null());

    /* Currently, no sys attribute ever reads as NULL. */
    *isnull = false;

    match attnum {
        SelfItemPointerAttributeNumber => {
            /* pass-by-reference datatype */
            result = PointerGetDatum(&raw const (*tup).t_self);
        }
        MinTransactionIdAttributeNumber => {
            result = TransactionIdGetDatum(HeapTupleHeaderGetRawXmin((*tup).t_data));
        }
        MaxTransactionIdAttributeNumber => {
            result = TransactionIdGetDatum(HeapTupleHeaderGetRawXmax((*tup).t_data));
        }
        MinCommandIdAttributeNumber | MaxCommandIdAttributeNumber => {
            /*
             * cmin and cmax are now both aliases for the same field, which
             * can in fact also be a combo command id.  XXX perhaps we should
             * return the "real" cmin or cmax if possible, that is if we are
             * inside the originating transaction?
             */
            result = CommandIdGetDatum(HeapTupleHeaderGetRawCommandId((*tup).t_data));
        }
        TableOidAttributeNumber => {
            result = ObjectIdGetDatum((*tup).t_tableOid);
        }
        _ => {
            elog!(ERROR, "invalid attnum: %d", attnum);
            /* result = 0;			/* keep compiler quiet */ */
        }
    }
    result
}

/* ----------------
 *		heap_copytuple
 *
 *		returns a copy of an entire tuple
 *
 * The HeapTuple struct, tuple header, and tuple data are all allocated
 * as a single palloc() block.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_copytuple(tuple: HeapTuple) -> HeapTuple {
    let newTuple: HeapTuple;

    if !HeapTupleIsValid(tuple) || (*tuple).t_data.is_null() {
        return null_mut();
    }

    newTuple = palloc(HEAPTUPLESIZE.wrapping_add((*tuple).t_len as Size)) as HeapTuple;
    (*newTuple).t_len = (*tuple).t_len;
    (*newTuple).t_self = (*tuple).t_self;
    (*newTuple).t_tableOid = (*tuple).t_tableOid;
    (*newTuple).t_data = (newTuple as *mut c_char).wrapping_add(HEAPTUPLESIZE) as HeapTupleHeader;
    memcpy(
        (*newTuple).t_data as *mut c_void,
        (*tuple).t_data as *const c_void,
        (*tuple).t_len as Size,
    );
    newTuple
}

/* ----------------
 *		heap_copytuple_with_tuple
 *
 *		copy a tuple into a caller-supplied HeapTuple management struct
 *
 * Note that after calling this function, the "dest" HeapTuple will not be
 * allocated as a single palloc() block (unlike with heap_copytuple()).
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_copytuple_with_tuple(src: HeapTuple, dest: HeapTuple) {
    if !HeapTupleIsValid(src) || (*src).t_data.is_null() {
        (*dest).t_data = null_mut();
        return;
    }

    (*dest).t_len = (*src).t_len;
    (*dest).t_self = (*src).t_self;
    (*dest).t_tableOid = (*src).t_tableOid;
    (*dest).t_data = palloc((*src).t_len as Size) as HeapTupleHeader;
    memcpy(
        (*dest).t_data as *mut c_void,
        (*src).t_data as *const c_void,
        (*src).t_len as Size,
    );
}

/*
 * Expand a tuple which has fewer attributes than required. For each attribute
 * not present in the sourceTuple, if there is a missing value that will be
 * used. Otherwise the attribute will be set to NULL.
 *
 * The source tuple must have fewer attributes than the required number.
 *
 * Only one of targetHeapTuple and targetMinimalTuple may be supplied. The
 * other argument must be NULL.
 */
unsafe fn expand_tuple(
    targetHeapTuple: *mut HeapTuple,
    targetMinimalTuple: *mut MinimalTuple,
    sourceTuple: HeapTuple,
    tupleDesc: TupleDesc,
) {
    pg_func!(expand_tuple);
    let mut attrmiss: *mut AttrMissing = null_mut();
    let mut attnum: c_int;
    let mut firstmissingnum: c_int;
    let mut hasNulls: bool = HeapTupleHasNulls(sourceTuple);
    let targetTHeader: HeapTupleHeader;
    let sourceTHeader: HeapTupleHeader = (*sourceTuple).t_data;
    let sourceNatts: c_int = HeapTupleHeaderGetNatts(sourceTHeader);
    let natts: c_int = (*tupleDesc).natts;
    let mut sourceNullLen: c_int;
    let targetNullLen: c_int;
    let sourceDataLen: Size = (*sourceTuple)
        .t_len
        .wrapping_sub((*sourceTHeader).t_hoff as uint32) as Size;
    let mut targetDataLen: Size;
    let mut len: Size;
    let hoff: c_int;
    let mut nullBits: *mut uint8 = null_mut();
    let mut bitMask: c_int = 0;
    let mut targetData: *mut c_char;
    let infoMask: *mut uint16;

    Assert!(
        (!targetHeapTuple.is_null() && targetMinimalTuple.is_null())
            || (targetHeapTuple.is_null() && !targetMinimalTuple.is_null())
    );

    if HeapTupleHeaderIsVersionedDatum(sourceTHeader) {
        heap_datum_check(sourceTHeader, tupleDesc);
    }

    Assert!(sourceNatts < natts);

    sourceNullLen = if hasNulls { BITMAPLEN(sourceNatts) } else { 0 };

    targetDataLen = sourceDataLen;

    if !(*tupleDesc).constr.is_null() && !(*(*tupleDesc).constr).missing.is_null() {
        /*
         * If there are missing values we want to put them into the tuple.
         * Before that we have to compute the extra length for the values
         * array and the variable length data.
         */
        attrmiss = (*(*tupleDesc).constr).missing;

        /*
         * Find the first item in attrmiss for which we don't have a value in
         * the source. We can ignore all the missing entries before that.
         */
        firstmissingnum = sourceNatts;
        while firstmissingnum < natts {
            if (*attrmiss.offset(firstmissingnum as isize)).am_present {
                break;
            } else {
                hasNulls = true;
            }
            firstmissingnum += 1;
        }

        /*
         * Now walk the missing attributes. If there is a missing value make
         * space for it. Otherwise, it's going to be NULL.
         */
        attnum = firstmissingnum;
        while attnum < natts {
            if (*attrmiss.offset(attnum as isize)).am_present {
                let att: *mut CompactAttribute = TupleDescCompactAttr(tupleDesc, attnum);

                targetDataLen = att_datum_alignby(
                    targetDataLen,
                    (*att).attalignby as usize,
                    (*att).attlen as c_int,
                    (*attrmiss.offset(attnum as isize)).am_value,
                );

                targetDataLen = att_addlength_datum(
                    targetDataLen,
                    (*att).attlen as c_int,
                    (*attrmiss.offset(attnum as isize)).am_value,
                );

                if !AllocSizeIsValid(targetDataLen) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                        errmsg!("tuple is too big")
                    );
                }
            } else {
                /* no missing value, so it must be null */
                hasNulls = true;
            }
            attnum += 1;
        }
    }
    /* end if have missing values */
    else {
        /*
         * If there are no missing values at all then NULLS must be allowed,
         * since some of the attributes are known to be absent.
         */
        hasNulls = true;
    }

    len = 0;

    if hasNulls {
        targetNullLen = BITMAPLEN(natts);
        len = len.wrapping_add(targetNullLen as Size);
    } else {
        targetNullLen = 0;
    }

    /*
     * Allocate and zero the space needed.  Note that the tuple body and
     * HeapTupleData management structure are allocated in one chunk.
     */
    if !targetHeapTuple.is_null() {
        len = len.wrapping_add(offset_of!(HeapTupleHeaderData, t_bits));
        len = MAXALIGN(len); /* align user data safely */
        hoff = len as c_int;
        len = len.wrapping_add(targetDataLen);

        *targetHeapTuple = palloc0(HEAPTUPLESIZE.wrapping_add(len)) as HeapTuple;
        targetTHeader =
            (*targetHeapTuple as *mut c_char).wrapping_add(HEAPTUPLESIZE) as HeapTupleHeader;
        (**targetHeapTuple).t_data = targetTHeader;
        (**targetHeapTuple).t_len = len as uint32;
        (**targetHeapTuple).t_tableOid = (*sourceTuple).t_tableOid;
        (**targetHeapTuple).t_self = (*sourceTuple).t_self;

        (*targetTHeader).t_infomask = (*sourceTHeader).t_infomask;
        (*targetTHeader).t_hoff = hoff as uint8;
        HeapTupleHeaderSetNatts(targetTHeader, natts);
        /* invalidates t_ctid */
        heap_tuple_set_datum(targetTHeader, tupleDesc, len as uint32);

        if targetNullLen > 0 {
            nullBits = ((**targetHeapTuple).t_data as *mut c_char)
                .wrapping_add(offset_of!(HeapTupleHeaderData, t_bits))
                as *mut uint8;
        }
        targetData = ((**targetHeapTuple).t_data as *mut c_char).wrapping_add(hoff as usize);
        infoMask = &raw mut (*targetTHeader).t_infomask;
    } else {
        len = len.wrapping_add(SizeofMinimalTupleHeader);
        len = MAXALIGN(len); /* align user data safely */
        hoff = len as c_int;
        len = len.wrapping_add(targetDataLen);

        *targetMinimalTuple = palloc0(len) as MinimalTuple;
        (**targetMinimalTuple).t_len = len as uint32;
        (**targetMinimalTuple).t_hoff = (hoff as Size).wrapping_add(MINIMAL_TUPLE_OFFSET) as uint8;
        (**targetMinimalTuple).t_infomask = (*sourceTHeader).t_infomask;
        /* Same macro works for MinimalTuples */
        /* HeapTupleHeaderSetNatts(*targetMinimalTuple, natts), written out: */
        (**targetMinimalTuple).t_infomask2 =
            (((**targetMinimalTuple).t_infomask2 as c_int & !HEAP_NATTS_MASK) | natts) as uint16;

        /* like HeapTupleHeaderClearDatum() */
        (**targetMinimalTuple).t_infomask =
            ((**targetMinimalTuple).t_infomask as c_int & !HEAP_IS_DATUM) as uint16;

        if targetNullLen > 0 {
            nullBits = (*targetMinimalTuple as *mut c_char)
                .wrapping_add(offset_of!(MinimalTupleData, t_bits))
                as *mut uint8;
        }
        targetData = (*targetMinimalTuple as *mut c_char).wrapping_add(hoff as usize);
        infoMask = &raw mut (**targetMinimalTuple).t_infomask;
    }

    if targetNullLen > 0 {
        if sourceNullLen > 0 {
            /* if bitmap pre-existed copy in - all is set */
            memcpy(
                nullBits as *mut c_void,
                (sourceTHeader as *mut c_char).wrapping_add(offset_of!(HeapTupleHeaderData, t_bits))
                    as *const c_void,
                sourceNullLen as Size,
            );
            nullBits = nullBits.wrapping_offset((sourceNullLen - 1) as isize);
        } else {
            sourceNullLen = BITMAPLEN(sourceNatts);
            /* Set NOT NULL for all existing attributes */
            memset(nullBits as *mut c_void, 0xff, sourceNullLen as Size);

            nullBits = nullBits.wrapping_offset((sourceNullLen - 1) as isize);

            if (sourceNatts & 0x07) != 0 {
                /* build the mask (inverted!) */
                bitMask = 0xff << (sourceNatts & 0x07);
                /* Voila */
                *nullBits = !bitMask as uint8;
            }
        }

        bitMask = 1 << ((sourceNatts - 1) & 0x07);
    } /* End if have null bitmap */

    memcpy(
        targetData as *mut c_void,
        ((*sourceTuple).t_data as *mut c_char).wrapping_add((*sourceTHeader).t_hoff as usize)
            as *const c_void,
        sourceDataLen,
    );

    targetData = targetData.wrapping_add(sourceDataLen);

    /* Now fill in the missing values */
    attnum = sourceNatts;
    while attnum < natts {
        let attr: *mut CompactAttribute = TupleDescCompactAttr(tupleDesc, attnum);

        if !attrmiss.is_null() && (*attrmiss.offset(attnum as isize)).am_present {
            fill_val(
                attr,
                if !nullBits.is_null() {
                    &raw mut nullBits
                } else {
                    null_mut()
                },
                &raw mut bitMask,
                &raw mut targetData,
                infoMask,
                (*attrmiss.offset(attnum as isize)).am_value,
                false,
            );
        } else {
            fill_val(
                attr,
                &raw mut nullBits,
                &raw mut bitMask,
                &raw mut targetData,
                infoMask,
                0 as Datum,
                true,
            );
        }
        attnum += 1;
    } /* end loop over missing attributes */
}

/*
 * Fill in the missing values for a minimal HeapTuple
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn minimal_expand_tuple(
    sourceTuple: HeapTuple,
    tupleDesc: TupleDesc,
) -> MinimalTuple {
    let mut minimalTuple: MinimalTuple = null_mut(); /* uninitialized in the C */

    expand_tuple(null_mut(), &raw mut minimalTuple, sourceTuple, tupleDesc);
    minimalTuple
}

/*
 * Fill in the missing values for an ordinary HeapTuple
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_expand_tuple(
    sourceTuple: HeapTuple,
    tupleDesc: TupleDesc,
) -> HeapTuple {
    let mut heapTuple: HeapTuple = null_mut(); /* uninitialized in the C */

    expand_tuple(&raw mut heapTuple, null_mut(), sourceTuple, tupleDesc);
    heapTuple
}

/* ----------------
 *		heap_copy_tuple_as_datum
 *
 *		copy a tuple as a composite-type Datum
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_copy_tuple_as_datum(tuple: HeapTuple, tupleDesc: TupleDesc) -> Datum {
    let td: HeapTupleHeader;

    /*
     * If the tuple contains any external TOAST pointers, we have to inline
     * those fields to meet the conventions for composite-type Datums.
     */
    if HeapTupleHasExternal(tuple) {
        return toast_flatten_tuple_to_datum((*tuple).t_data, (*tuple).t_len, tupleDesc);
    }

    /*
     * Fast path for easy case: just make a palloc'd copy and insert the
     * correct composite-Datum header fields (since those may not be set if
     * the given tuple came from disk, rather than from heap_form_tuple).
     */
    td = palloc((*tuple).t_len as Size) as HeapTupleHeader;
    memcpy(
        td as *mut c_void,
        (*tuple).t_data as *const c_void,
        (*tuple).t_len as Size,
    );

    /* if wrongly marked, set the type from scratch */
    if HeapTupleHeaderReallyIsDatum(td) {
        heap_datum_update_type(td, tupleDesc);
    } else {
        heap_tuple_set_datum(td, tupleDesc, (*tuple).t_len);
    }

    PointerGetDatum(td)
}

/*
 * heap_form_tuple
 *		construct a tuple from the given values[] and isnull[] arrays,
 *		which are of the length indicated by tupleDescriptor->natts
 *
 * The result is allocated in the current memory context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_form_tuple(
    tupleDescriptor: TupleDesc,
    values: *const Datum,
    isnull: *const bool,
) -> HeapTuple {
    pg_func!(heap_form_tuple);
    let tuple: HeapTuple; /* return tuple */
    let td: HeapTupleHeader; /* tuple data */
    let mut len: Size;
    let data_len: Size;
    let hoff: c_int;
    let mut hasnull: bool = false;
    let numberOfAttributes: c_int = (*tupleDescriptor).natts;

    if numberOfAttributes > MaxTupleAttributeNumber {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_COLUMNS),
            errmsg!(
                "number of columns (%d) exceeds limit (%d)",
                numberOfAttributes,
                MaxTupleAttributeNumber
            )
        );
    }

    /*
     * Check for nulls and determine the size of the data area.
     *
     * PERF: one pass where 19.0 makes two (compute_data_size_inline).
     */
    data_len = compute_data_size_inline(tupleDescriptor, values, isnull, false, &raw mut hasnull);

    /*
     * Determine total space needed
     */
    len = offset_of!(HeapTupleHeaderData, t_bits);

    if hasnull {
        len = len.wrapping_add(BITMAPLEN(numberOfAttributes) as Size);
    }

    len = MAXALIGN(len); /* align user data safely */
    hoff = len as c_int;

    len = len.wrapping_add(data_len);

    /*
     * Allocate the space needed.  Note that the tuple body and HeapTupleData
     * management structure are allocated in one chunk.
     *
     * PERF: 19.0 allocates with palloc0.  As in heap_form_minimal_tuple, the
     * same size is allocated with palloc, the HeapTupleData and the header
     * up to t_hoff are zeroed, and fill_tuple_data writes every byte of the
     * data area.
     */
    tuple = palloc(HEAPTUPLESIZE.wrapping_add(len)) as HeapTuple;
    zero_header(
        tuple as *mut c_char,
        HEAPTUPLESIZE.wrapping_add(hoff as usize),
        HEAPTUPLESIZE + MAXALIGN(offset_of!(HeapTupleHeaderData, t_bits)),
    );
    td = (tuple as *mut c_char).wrapping_add(HEAPTUPLESIZE) as HeapTupleHeader;
    (*tuple).t_data = td;

    /*
     * And fill in the information.  Note we fill the Datum fields even though
     * this tuple may never become a Datum.  This lets HeapTupleHeaderGetDatum
     * identify the tuple type if needed.
     */
    (*tuple).t_len = len as uint32;
    ItemPointerSetInvalid(&raw mut (*tuple).t_self);
    (*tuple).t_tableOid = InvalidOid;

    /*
     * Mark the tuple as a datum-style tuple. This is safe even if we
     * eventually use it as a row type tuple, as e.g. inserting it into a
     * table will reset the relevant state.
     *
     * The reason we always set the datum fields is that there are a lot of
     * callers to heap_form_tuple() and the vast majority should have the
     * datum information. It's easier to call HeapTupleHeaderClearDatum() in
     * the few other cases.
     */
    HeapTupleHeaderSetNatts(td, numberOfAttributes);
    (*td).t_hoff = hoff as uint8;

    heap_tuple_set_datum(td, tupleDescriptor, len as uint32);

    {
        let data: *mut c_char = (td as *mut c_char).wrapping_add(hoff as usize);
        let end: *mut c_char = data.wrapping_add(data_len);
        let infomask: *mut uint16 = &raw mut (*td).t_infomask;

        if hasnull {
            let bit: *mut uint8 = (&raw mut (*td).t_bits).cast::<uint8>();

            fill_tuple_data::<true, false>(
                tupleDescriptor,
                values,
                isnull,
                data,
                end,
                infomask,
                bit,
            );
        } else {
            fill_tuple_data::<false, false>(
                tupleDescriptor,
                values,
                isnull,
                data,
                end,
                infomask,
                null_mut(),
            );
        }
    }

    tuple
}

/*
 * heap_modify_tuple
 *		form a new tuple from an old tuple and a set of replacement values.
 *
 * The replValues, replIsnull, and doReplace arrays must be of the length
 * indicated by tupleDesc->natts.  The new tuple is constructed using the data
 * from replValues/replIsnull at columns where doReplace is true, and using
 * the data from the old tuple at columns where doReplace is false.
 *
 * The result is allocated in the current memory context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_modify_tuple(
    tuple: HeapTuple,
    tupleDesc: TupleDesc,
    replValues: *const Datum,
    replIsnull: *const bool,
    doReplace: *const bool,
) -> HeapTuple {
    let numberOfAttributes: c_int = (*tupleDesc).natts;
    let mut attoff: c_int;
    let values: *mut Datum;
    let isnull: *mut bool;
    let newTuple: HeapTuple;

    /*
     * allocate and fill values and isnull arrays from either the tuple or the
     * repl information, as appropriate.
     *
     * NOTE: it's debatable whether to use heap_deform_tuple() here or just
     * heap_getattr() only the non-replaced columns.  The latter could win if
     * there are many replaced columns and few non-replaced ones. However,
     * heap_deform_tuple costs only O(N) while the heap_getattr way would cost
     * O(N^2) if there are many non-replaced columns, so it seems better to
     * err on the side of linear cost.
     */
    values = palloc_array::<Datum>(numberOfAttributes as Size);
    isnull = palloc_array::<bool>(numberOfAttributes as Size);

    heap_deform_tuple(tuple, tupleDesc, values, isnull);

    attoff = 0;
    while attoff < numberOfAttributes {
        if *doReplace.offset(attoff as isize) {
            *values.offset(attoff as isize) = *replValues.offset(attoff as isize);
            *isnull.offset(attoff as isize) = *replIsnull.offset(attoff as isize);
        }
        attoff += 1;
    }

    /*
     * create a new tuple from the values and isnull arrays
     */
    newTuple = heap_form_tuple(tupleDesc, values, isnull);

    pfree(values as *mut c_void);
    pfree(isnull as *mut c_void);

    /*
     * copy the identification info of the old tuple: t_self, t_tableOid.
     *
     * We used to also set t_data->t_ctid here, but that would invalidate the
     * version included in datum tuples. There are no known callers that need
     * t_ctid copied.
     */
    (*newTuple).t_self = (*tuple).t_self;
    (*newTuple).t_tableOid = (*tuple).t_tableOid;

    newTuple
}

/*
 * heap_modify_tuple_by_cols
 *		form a new tuple from an old tuple and a set of replacement values.
 *
 * This is like heap_modify_tuple, except that instead of specifying which
 * column(s) to replace by a boolean map, an array of target column numbers
 * is used.  This is often more convenient when a fixed number of columns
 * are to be replaced.  The replCols, replValues, and replIsnull arrays must
 * be of length nCols.  Target column numbers are indexed from 1.
 *
 * The result is allocated in the current memory context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_modify_tuple_by_cols(
    tuple: HeapTuple,
    tupleDesc: TupleDesc,
    nCols: c_int,
    replCols: *const c_int,
    replValues: *const Datum,
    replIsnull: *const bool,
) -> HeapTuple {
    pg_func!(heap_modify_tuple_by_cols);
    let numberOfAttributes: c_int = (*tupleDesc).natts;
    let values: *mut Datum;
    let isnull: *mut bool;
    let newTuple: HeapTuple;
    let mut i: c_int;

    /*
     * allocate and fill values and isnull arrays from the tuple, then replace
     * selected columns from the input arrays.
     */
    values = palloc_array::<Datum>(numberOfAttributes as Size);
    isnull = palloc_array::<bool>(numberOfAttributes as Size);

    heap_deform_tuple(tuple, tupleDesc, values, isnull);

    i = 0;
    while i < nCols {
        let attnum: c_int = *replCols.offset(i as isize);

        if attnum <= 0 || attnum > numberOfAttributes {
            elog!(ERROR, "invalid column number %d", attnum);
        }
        *values.offset((attnum - 1) as isize) = *replValues.offset(i as isize);
        *isnull.offset((attnum - 1) as isize) = *replIsnull.offset(i as isize);
        i += 1;
    }

    /*
     * create a new tuple from the values and isnull arrays
     */
    newTuple = heap_form_tuple(tupleDesc, values, isnull);

    pfree(values as *mut c_void);
    pfree(isnull as *mut c_void);

    /* see equivalent code in heap_modify_tuple() */
    (*newTuple).t_self = (*tuple).t_self;
    (*newTuple).t_tableOid = (*tuple).t_tableOid;

    newTuple
}

/*
 * Mark the tuple as a datum-style tuple.
 *
 * This includes setting the datum's length, typeid and version information.
 *
 * The caller already needs to have done HeapTupleHeaderSetNatts().
 *
 * Note that the caller needs to be sure that it is safe to use tupleDesc to
 * deform tup, since this function may remove information that could otherwise
 * have been used to detect unsafe deforming.
 *
 * See also src/backend/catalog/README.attver.md
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_tuple_set_datum(
    tup: HeapTupleHeader,
    tupleDesc: TupleDesc,
    len: uint32,
) {
    pg_func!(heap_tuple_set_datum);
    HeapTupleHeaderSetDatumLength(tup, len);
    HeapTupleHeaderSetTypeId(tup, (*tupleDesc).tdtypeid);
    HeapTupleHeaderSetDatum(tup);

    if (*tupleDesc).tdtypeid == RECORDOID as Oid {
        /*
         * RECORDOID tuples are not protected by versioning (and do not need
         * to be).
         */
        HeapTupleHeaderSetTypMod(tup, (*tupleDesc).tdtypmod);

        /*
         * Invalidating t_ctid makes the tuple an unversioned datum, even if
         * it previously was a versioned one.
         */
        ItemPointerSetInvalid(&raw mut (*tup).t_ctid);
    } else {
        let natts: c_int = HeapTupleHeaderGetNatts(tup);
        let version: XLogRecPtr;

        /*
         * Stamp the datum with the version of the last attribute it actually
         * contains, not the version of the last attribute in the tuple desc.
         * That is important in case the tuple has fewer attributes than the
         * descriptor.
         *
         * A zero-attribute tuple contains no data to decode, so it is always
         * safe to deform; give it an explicit version of InvalidXLogRecPtr,
         * so it can be deformed if columns are added later (as the version is
         * stored in pg_attribute, a rowtype without columns has no version).
         *
         * It is never valid to have fewer attributes in the descriptor than
         * the tuple when forming a tuple, so error out in that case.
         * Hopefully unreachable.
         */
        if natts == 0 {
            version = InvalidXLogRecPtr as XLogRecPtr;
        } else if natts == (*tupleDesc).natts {
            version = TupleDescGetVersion(tupleDesc);
        } else if natts < (*tupleDesc).natts {
            version = TupleDescGetAttrVersion(tupleDesc, natts as AttrNumber);
        } else {
            elog!(
                ERROR,
                "datum's descriptor has fewer (%d) attributes than tuple (%d)",
                (*tupleDesc).natts,
                natts
            );
        }

        HeapTupleHeaderSetVersion(tup, version);
    }
}

/*
 * Update the type of a datum tuple to the type of tupleDesc.
 *
 * If the tuple already is a versioned datum, it is verified to be compatible
 * with tupleDesc first, as relabeling it would otherwise hide a
 * mismatch.
 *
 * Additionally, if the current type and the target type differ, the types are
 * verified to be compatible (if possible).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_datum_update_type(tup: HeapTupleHeader, tupleDesc: TupleDesc) {
    Assert!(HeapTupleHeaderReallyIsDatum(tup));

    heap_datum_check_coercion(tup, tupleDesc);

    heap_tuple_set_datum(tup, tupleDesc, HeapTupleHeaderGetDatumLength(tup));
}

/*
 * Verify that the datum tuple "tup" can be deformed with "deformingDesc",
 * the descriptor the caller wants to use.
 *
 * "datumDesc" is the descriptor of the datum's own row type, against which
 * the datum's version has already been checked (if it is versioned).  Only
 * the attributes present in the tuple are compared, so this does not
 * establish that the two descriptors are interchangeable for other tuples.
 */
unsafe fn verify_tupledesc_compatibility(
    tup: HeapTupleHeader,
    datumDesc: TupleDesc,
    deformingDesc: TupleDesc,
) {
    pg_func!(verify_tupledesc_compatibility);
    let datum_natts: c_int = HeapTupleHeaderGetNatts(tup);
    let error_level: c_int = if composite_type_mismatch == COMPOSITE_TYPE_MISMATCH_WARN as c_int {
        WARNING
    } else {
        ERROR
    };

    /*
     * Should never get here with a datumDesc that has insufficient
     * attributes.
     */
    if (*datumDesc).natts < datum_natts {
        elog!(
            error_level,
            "datum's descriptor has fewer (%d) attributes than tuple (%d)",
            (*datumDesc).natts,
            datum_natts
        );
        return;
    }

    /*
     * We sometimes may get called with a deformingDesc that has extra
     * attributes for resjunk columns. That's safe iff the tuple itself does
     * not have those columns (the expected case). But we can't accept cases
     * where the datum has more attributes than deformingDesc.
     */
    if unlikely((*deformingDesc).natts < datum_natts) {
        ereport!(
            error_level,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "tuple descriptor has fewer (%d) attributes than tuple (%d)",
                (*deformingDesc).natts,
                datum_natts
            )
        );
        return;
    }

    /*
     * The message isn't translatable, due to the interpolated format strings.
     * That's OK, as this is just a defensive layer that shouldn't be reached.
     *
     * With composite_type_mismatch = warn, only the first mismatch is
     * reported.
     */
    /*
     * #define check_attribute_aspect(aspect, format) \
     *	if (unlikely(attr_datum->aspect != attr_deform->aspect)) \
     *	{ \
     *		ereport(error_level, \
     *				errcode(ERRCODE_DATATYPE_MISMATCH), \
     *				errmsg_internal("datum attribute \"%s\" at position %d does not match deforming descriptor's %s ("format" vs "format")", \
     *								NameStr(attr_datum->attname), \
     *								i + 1, \
     *								CppAsString(aspect), \
     *								attr_datum->aspect, attr_deform->aspect) \
     *			); \
     *		return; \
     *	}
     *
     * A macro here too, as it returns.  Each use spells out the pasted
     * format and the conversion the C's variadic call applies to the
     * aspect (bool and char are promoted to int; "%u" takes the bools as
     * unsigned int).
     */
    macro_rules! check_attribute_aspect {
        ($attr_datum:expr, $attr_deform:expr, $i:expr, $aspect:ident, $aspect_str:literal, $fmt:literal, $conv:ty) => {
            if unlikely((*$attr_datum).$aspect != (*$attr_deform).$aspect) {
                ereport!(
                    error_level,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg_internal!(
                        $fmt,
                        NameStr(&raw const (*$attr_datum).attname),
                        $i + 1,
                        $aspect_str.as_ptr(),
                        (*$attr_datum).$aspect as $conv,
                        (*$attr_deform).$aspect as $conv
                    )
                );
                return;
            }
        };
    }

    let mut i: c_int = 0;
    while i < datum_natts {
        let attr_datum: Form_pg_attribute = TupleDescAttr(datumDesc, i);
        let attr_deform: Form_pg_attribute = TupleDescAttr(deformingDesc, i);

        /* don't care about the attribute's name being the same */

        if unlikely((*attr_datum).attisdropped != (*attr_deform).attisdropped) {
            /*
             * Targetlists can represent dropped columns as NULL::int4.  A
             * NULL attribute consumes neither bytes nor alignment, so its
             * type and storage metadata need not match for deforming to be
             * safe.
             *
             * See eval-plan-qual-dropped-column.spec for a test exercising
             * this path.
             */
            let isnull: bool = ((*tup).t_infomask as c_int & HEAP_HASNULL) != 0
                && att_isnull(i, (&raw const (*tup).t_bits).cast::<uint8>());

            /*
             * XXX: At some point in the future we should also check that
             * attr_deform's NOT NULLness matches, due to the optimized
             * deforming slots can use for NOT NULL columns. But right now we
             * don't know if that's guaranteed here (and the constraints
             * applying to the tuple might not yet have been validated). We
             * also, at the moment, won't get here for slots with that
             * optimization. Therefore delay this for later.
             */
            if isnull {
                i += 1;
                continue;
            }
        }

        /* Other dropped-column mismatches require explicit conversion. */
        check_attribute_aspect!(
            attr_datum,
            attr_deform,
            i,
            attisdropped,
            c"attisdropped",
            "datum attribute \"%s\" at position %d does not match deforming descriptor's %s (%u vs %u)",
            c_uint
        );

        /*
         * While, with an atttypid mismatch, the types could be binary
         * coercible, we can't know that here, and in any case, it should have
         * led to attribute mapping being used.
         */
        if !(*attr_datum).attisdropped {
            check_attribute_aspect!(
                attr_datum,
                attr_deform,
                i,
                atttypid,
                c"atttypid",
                "datum attribute \"%s\" at position %d does not match deforming descriptor's %s (%u vs %u)",
                Oid
            );
        }
        check_attribute_aspect!(
            attr_datum,
            attr_deform,
            i,
            attlen,
            c"attlen",
            "datum attribute \"%s\" at position %d does not match deforming descriptor's %s (%d vs %d)",
            c_int
        );
        check_attribute_aspect!(
            attr_datum,
            attr_deform,
            i,
            attalign,
            c"attalign",
            "datum attribute \"%s\" at position %d does not match deforming descriptor's %s (%c vs %c)",
            c_int
        );

        /*
         * If the attribute is dropped, byval does not matter. It'd generally
         * be correct to check byval regardless, but check_attrmap_match()
         * doesn't currently, so that could cause spurious errors.
         */
        if !(*attr_datum).attisdropped {
            /*
             * Theoretically bool could be wider than char, so I'm using %u
             * here.
             */
            check_attribute_aspect!(
                attr_datum,
                attr_deform,
                i,
                attbyval,
                c"attbyval",
                "datum attribute \"%s\" at position %d does not match deforming descriptor's %s (%u vs %u)",
                c_uint
            );
        }

        /*
         * It does not seem necessary to compare atttypmod, attcollation, etc,
         * they are not required to match for correct deforming.
         */
        i += 1;
    }
    /* #undef check_attribute_aspect */
}

/*
 * Report accessing a tuple with an incompatible tuple descriptor, due to a
 * version mismatch.  descVersion is the version the tuple was compared with,
 * see datum_attribute_version_ok().  This is out-of-line because it can be
 * reached via several paths.
 */
#[inline(never)]
unsafe fn heap_datum_version_mismatch_error(
    tupTypeid: Oid,
    descTypeid: Oid,
    tupVersion: XLogRecPtr,
    descVersion: XLogRecPtr,
) {
    pg_func!(heap_datum_version_mismatch_error);
    let error_level: c_int = if composite_type_mismatch == COMPOSITE_TYPE_MISMATCH_WARN as c_int {
        WARNING
    } else {
        ERROR
    };

    /*
     * NB: We can't embed the versions in the primary message without making
     * test output unstable. Putting them into DETAIL would require the tests
     * to use \set VERBOSITY terse, which would also hide the other DETAIL and
     * CONTEXT lines that many of them benefit from. Therefore the versions
     * are only reported in the server log. That's not pretty, but ...
     */

    /* log details about the mismatch */
    ereport!(
        LOG_SERVER_ONLY as c_int,
        errcode(ERRCODE_DATUM_VERSION_MISMATCH),
        errmsg!(
            "tuple descriptor for type %s (OID %u), version %X/%X is incompatible with tuple type %s (OID %u), version %X/%X",
            format_type_be(descTypeid),
            descTypeid,
            /* LSN_FORMAT_ARGS(descVersion) */
            (descVersion >> 32) as uint32,
            descVersion as uint32,
            format_type_be(tupTypeid),
            tupTypeid,
            /* LSN_FORMAT_ARGS(tupVersion) */
            (tupVersion >> 32) as uint32,
            tupVersion as uint32
        )
    );

    /* raise the actual error / warning */
    ereport!(
        error_level,
        errcode(ERRCODE_DATUM_VERSION_MISMATCH),
        if tupVersion < descVersion {
            errmsg!("row type of datum tuple was altered after the datum's creation")
        } else {
            errmsg!("using outdated tuple descriptor when deforming row type")
        },
        errhint!("See server log for additional details.")
    );
}

/*
 * Check if the tuple can be safely decoded, despite a mismatch between the
 * descriptor's version and the tuple's, due to the tuple having fewer
 * attributes and that subset having a matching version.
 *
 * This can happen legitimately if the tuple has fewer attributes than the
 * descriptor, and only attributes not included in the tuple have been
 * altered.  To handle that case, we just need to compare the tuple's version
 * with the version number of attribute tupNatts in the tuple descriptor.
 *
 * *cmpVersion is set to the version the tuple was compared with, for the
 * caller to report a mismatch.
 */
unsafe fn datum_attribute_version_ok(
    tupleDesc: TupleDesc,
    tupNatts: c_int,
    tupVersion: XLogRecPtr,
    cmpVersion: *mut XLogRecPtr,
) -> bool {
    *cmpVersion = TupleDescGetVersion(tupleDesc);

    /* should only be called if the aggregate version does not match */
    Assert!(*cmpVersion != tupVersion);

    /* always safe to deform no columns */
    if tupNatts == 0 {
        return true;
    }

    /*
     * Iff the tuple is lacking columns in the descriptor, we can check the
     * version of the last column present.
     *
     * We do not allow cases where the tuple descriptor has fewer columns than
     * the tuple, as that indicates using a too old descriptor. It might be
     * safe to allow that in some cases, but there don't seem to be any
     * convincing cases that'd benefit.
     */
    if (*tupleDesc).natts > tupNatts {
        *cmpVersion = TupleDescGetAttrVersion(tupleDesc, tupNatts as AttrNumber);
        return tupVersion == *cmpVersion;
    }

    false
}

/*
 * Fetch and return a pinned TupleDesc for the type/typmod combination.
 *
 * This switches to CurTransactionContext during the fetch, in case we get
 * called from within something like a tuplesort with a bump context (which
 * does not support freeing), which could be a problem during a syscache
 * miss. Because syscache misses can leak some memory, it should be a context
 * with a somewhat bounded lifetime. Using the current transaction context
 * seems like the most obvious choice.
 */
unsafe fn heap_datum_fetch_tupledesc(tupTypeid: Oid, tupTypmod: int32) -> TupleDesc {
    let oldContext: MemoryContext = MemoryContextSwitchTo(CurTransactionContext);
    let descForTuple: TupleDesc = lookup_rowtype_tupdesc(tupTypeid, tupTypmod);

    MemoryContextSwitchTo(oldContext);

    descForTuple
}

/*
 * Fetch the tuple descriptor for the tuple using the tuple's typeid, check
 * that the tuple has the same version as that fetched descriptor and finally
 * verify that the callerDesc is compatible with that fetched TupleDesc.
 *
 * Normally this should not be needed, but we have a few codepaths that use
 * tuple descriptors that are verified to be compatible, with mismatching
 * typeids. In the places this function is used, we can't be sure that the
 * mismatch is harmless, so we re-verify compatibility.
 *
 * NB: This is not cheap, so it's worth making sure that this path is only
 * reached for cases with significant per-row costs.
 */
unsafe fn heap_datum_fetch_compare_tupledesc(
    tup: HeapTupleHeader,
    tupTypeid: Oid,
    tupTypmod: int32,
    callerDesc: TupleDesc,
) {
    let tupNatts: c_int = HeapTupleHeaderGetNatts(tup);
    let descForTuple: TupleDesc = heap_datum_fetch_tupledesc(tupTypeid, tupTypmod);
    let descForTupleVersion: XLogRecPtr = TupleDescGetVersion(descForTuple);

    /*
     * First check if the tuple descriptor we just looked up has a compatible
     * version. It's possible there have been incompatible alterations since
     * the tuple was formed.
     */
    if HeapTupleHeaderIsVersionedDatum(tup) {
        let tupVersion: XLogRecPtr = HeapTupleHeaderGetVersion(tup);
        let mut cmpVersion: XLogRecPtr = 0; /* uninitialized in the C */

        if unlikely(descForTupleVersion != tupVersion)
            && !datum_attribute_version_ok(descForTuple, tupNatts, tupVersion, &raw mut cmpVersion)
        {
            heap_datum_version_mismatch_error(
                tupTypeid,
                (*descForTuple).tdtypeid,
                tupVersion,
                cmpVersion,
            );
        }
    }

    /*
     * Now check that the caller's descriptor can decode this particular
     * tuple, including any physically NULL dropped-column placeholders.
     */
    verify_tupledesc_compatibility(tup, descForTuple, callerDesc);

    ReleaseTupleDesc(descForTuple);
}

/*
 * Try to verify that it is safe to coerce tup to have targetDesc's type.
 *
 * This will often be used when the types don't actually differ, so we try to
 * avoid unnecessary checks.
 */
unsafe fn heap_datum_check_coercion(tup: HeapTupleHeader, targetDesc: TupleDesc) {
    let tupTypeid: Oid = HeapTupleHeaderGetTypeId(tup);
    let tupTypmod: int32 = HeapTupleHeaderGetTypMod(tup);

    Assert!(HeapTupleHeaderIsDatum(tup));

    if unlikely(composite_type_mismatch == COMPOSITE_TYPE_MISMATCH_DISABLED as c_int) {
        return;
    }

    /* can't check if this is wrongly marked as a datum tuple */
    if !HeapTupleHeaderReallyIsDatum(tup) {
        return;
    }

    /*
     * Source tuple has an ephemeral row type, so we can't fetch the tuple's
     * desc to cross-check against.
     */
    if tupTypeid == RECORDOID as Oid && tupTypmod == -1 {
        return;
    }

    if tupTypeid != (*targetDesc).tdtypeid
        || ((*targetDesc).tdtypeid == RECORDOID as Oid && tupTypmod != (*targetDesc).tdtypmod)
    {
        /*
         * The tuple's type and the target type differ, cross check the tuple
         * descriptors against each other.
         */
        heap_datum_fetch_compare_tupledesc(tup, tupTypeid, tupTypmod, targetDesc);
    } else if HeapTupleHeaderIsVersionedDatum(tup)
        && TupleDescGetVersion(targetDesc) != HeapTupleHeaderGetVersion(tup)
    {
        /*
         * While the tuple's type and the target type are the same, their
         * versions differ. Make sure that's OK.
         */
        heap_datum_check(tup, targetDesc);
    }
}

/*
 * Check that a versioned datum tuple can be safely decoded with the
 * tupleDesc, raise an error if not.
 *
 * It is an error to call this for an unversioned datum, callers need to check
 * HeapTupleHeaderIsVersionedDatum() first.
 *
 * This function implements the attribute versioning checks described in
 * src/backend/catalog/README.attver.md.  For partially historical reasons, it
 * needs to handle some corner cases, described below.
 *
 * In addition to the versioning checks, this also, if the descriptor and the
 * tuple are for different types, tries to check that the datum's and the
 * descriptor's types are compatible.  We should work towards making such
 * mismatches errors, but until then the additional checks are helpful.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_datum_check(tup: HeapTupleHeader, tupleDesc: TupleDesc) {
    pg_func!(heap_datum_check);
    let descVersion: XLogRecPtr = TupleDescGetVersion(tupleDesc);
    let tupTypeid: Oid = HeapTupleHeaderGetTypeId(tup);
    let tupTypmod: int32 = HeapTupleHeaderGetTypMod(tup);
    let tupVersion: XLogRecPtr;

    if unlikely(composite_type_mismatch == COMPOSITE_TYPE_MISMATCH_DISABLED as c_int) {
        return;
    }

    /*
     * This should not be reachable, but given this is new infrastructure and
     * out-of-tree code might be doing unexpected things, it seems better to
     * verify with a runtime check than just an Assert().
     */
    if unlikely(!HeapTupleHeaderIsVersionedDatum(tup)) {
        elog!(ERROR, "heap_datum_check() called on an unversioned datum");
    }

    /* can't check if this is wrongly marked as a datum tuple */
    if unlikely(!HeapTupleHeaderReallyIsDatum(tup)) {
        return;
    }

    tupVersion = HeapTupleHeaderGetVersion(tup);

    if unlikely((*tupleDesc).tdtypeid == RECORDOID as Oid) {
        /*
         * It's possible that we will get called with a RECORDOID tupledesc
         * but the datum has a different type, e.g. because some function just
         * updated the descriptor's type to RECORDOID.  In that case it's
         * really the caller's responsibility to have made sure that the type
         * is right. But we better make sure anyway.
         *
         * While it's not cheap, we can make sure this is safe by first
         * fetching the tuple descriptor for the tuple, verifying that its
         * version matches, and then checking that the two tuple descriptors
         * are compatible.
         *
         * The known paths reaching here involve per-row triggers, and
         * EvalPlanQual rechecks of whole-row references to function scans,
         * where the cost of the additional checking is acceptable.
         */
        heap_datum_fetch_compare_tupledesc(tup, tupTypeid, tupTypmod, tupleDesc);
    } else if unlikely(tupTypeid == InvalidOid) {
        /*
         * This could happen if code does a heap_form_tuple() and then
         * overwrites typeid etc with invalid fields. However most such code
         * is already handled via the HeapTupleHeaderReallyIsDatum() above.
         *
         * NB: In contrast to some other paths in this function, we can't
         * fetch the tuple's "real" tuple descriptor, we lack a valid type
         * oid.
         */
        ereport!(
            ERROR,
            errmsg_internal!("datum tuple without type information"),
            errhint_internal!("An extension may need to be updated.")
        );
    } else if unlikely(tupTypeid == RECORDOID as Oid) {
        /*
         * The tupledesc has a version number, but the tuple is a record
         * tuple, for which we do not store a version number (since it has to
         * be a blessed tupledesc that can never change and there are no
         * catalog entries to associate the version with either).
         *
         * This should not be reached, we don't mark a datum as versioned for
         * RECORDOID, but could be reached if some caller relabels a versioned
         * datum as RECORDOID without going through heap_tuple_set_datum().
         */
        elog!(
            ERROR,
            "processing record datum (%u, %d) with rowtype tupdesc (%u, %d, %X/%X)",
            tupTypeid,
            tupTypmod,
            (*tupleDesc).tdtypeid,
            (*tupleDesc).tdtypmod,
            /* LSN_FORMAT_ARGS(descVersion) */
            (descVersion >> 32) as uint32,
            descVersion as uint32
        );
    } else if unlikely((*tupleDesc).tdtypeid != tupTypeid) {
        /*
         * In some partitioned workloads, we currently use the parent
         * tupledesc to deform a child tuple, or vice versa. Typically the
         * caller will have verified that no conversion is necessary (c.f.
         * build_attrmap_by_name_if_req()), but we can't verify that that
         * happened here.
         *
         * XXX: This code pattern seems problematic, but it's probably not
         * feasible to fix this in the back branches. Medium term I think the
         * tuple conversion paths should update the tuple's typeid even when
         * otherwise no conversion is needed.
         *
         * To make sure this cannot lead to unsafe deforming, we check that
         * the tuple descriptor for the tuple (identified by typeid and
         * version) and the one used by the caller are compatible.
         *
         * The known cases leading here are DML with triggers and/or ON
         * CONFLICT, where the per-row cost of this check is acceptable.
         */
        heap_datum_fetch_compare_tupledesc(tup, tupTypeid, tupTypmod, tupleDesc);
    } else if unlikely(tupVersion != descVersion) {
        let mut cmpVersion: XLogRecPtr = 0; /* uninitialized in the C */

        /*
         * The tuple's version does not match the tuple descriptor's.
         *
         * Check if that's solely because the tuple is shorter (i.e. only new
         * columns have been added since the tuple was formed).
         *
         * Otherwise report the mismatch.
         */
        if !datum_attribute_version_ok(
            tupleDesc,
            HeapTupleHeaderGetNatts(tup),
            tupVersion,
            &raw mut cmpVersion,
        ) {
            heap_datum_version_mismatch_error(
                tupTypeid,
                (*tupleDesc).tdtypeid,
                tupVersion,
                cmpVersion,
            );
        }
    }
}

/*
 * Helper for DatumGetHeapTupleHeader / DatumGetHeapTupleHeaderCopy.
 *
 * This implements the "Upgrading from pre-versioning composite datums" logic
 * in src/backend/catalog/README.attver.md.
 *
 * Due to requiring a copy of the input tuple, this isn't exactly cheap, but
 * there should be fewer and fewer unversioned tuples in clusters over time, as
 * such datums get re-formed or deleted. We unfortunately can't just fix them
 * in-place without causing larger issues.
 */
#[inline(always)]
unsafe fn DatumGetHeapTupleHeaderImpl(
    t: Datum,
    mut copy: bool,
    was_datum: *mut bool,
) -> HeapTupleHeader {
    let tpr: *mut varlena = DatumGetPointer(t) as *mut varlena;
    let mut tp: HeapTupleHeader;
    let tupTypeid: Oid;

    if copy {
        tp = pg_detoast_datum_copy(tpr) as HeapTupleHeader;
    } else {
        tp = pg_detoast_datum(tpr) as HeapTupleHeader;
        copy = tp as *mut varlena != tpr;
    }

    tupTypeid = HeapTupleHeaderGetTypeId(tp);

    if !was_datum.is_null() {
        *was_datum = true;
    }

    if !HeapTupleHeaderIsDatum(tp) {
        Assert!(HeapTupleHeaderGetDatumLength(tp) > 0);

        if !was_datum.is_null() {
            *was_datum = false;
        }

        /*
         * We need to modify the tuple header but it hasn't been copied yet
         * (not detoasted, not called by DatumGetHeapTupleHeaderCopy), copy it
         * now.
         */
        if !copy {
            let sz: Size = HeapTupleHeaderGetDatumLength(tp) as Size;
            let tp2: HeapTupleHeader;

            copy = true;
            let _ = copy; /* the C's dead store */

            tp2 = palloc(sz) as HeapTupleHeader;
            memcpy(tp2 as *mut c_void, tp as *const c_void, sz);
            tp = tp2;
        }

        /*
         * Mark as a datum tuple, versioned at version InvalidXLogRecPtr
         * unless it's a RECORDOID style datum.
         */
        HeapTupleHeaderSetDatum(tp);
        if tupTypeid != RECORDOID as Oid {
            HeapTupleHeaderSetVersion(tp, InvalidXLogRecPtr as XLogRecPtr);
        }
    }

    Assert!(HeapTupleHeaderReallyIsDatum(tp));

    tp
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DatumGetHeapTupleHeader(t: Datum) -> HeapTupleHeader {
    DatumGetHeapTupleHeaderImpl(t, false, null_mut())
}

/*
 * Like DatumGetHeapTupleHeader but returns whether the datum was already
 * marked as a datum in *was_datum.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DatumGetHeapTupleHeaderExt(
    t: Datum,
    was_datum: *mut bool,
) -> HeapTupleHeader {
    DatumGetHeapTupleHeaderImpl(t, false, was_datum)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DatumGetHeapTupleHeaderCopy(t: Datum) -> HeapTupleHeader {
    DatumGetHeapTupleHeaderImpl(t, true, null_mut())
}

/*
 * heap_deform_tuple
 *		Given a tuple, extract data into values/isnull arrays; this is
 *		the inverse of heap_form_tuple.
 *
 *		Storage for the values/isnull arrays is provided by the caller;
 *		it should be sized according to tupleDesc->natts not
 *		HeapTupleHeaderGetNatts(tuple->t_data).
 *
 *		Note that for pass-by-reference datatypes, the pointer placed
 *		in the Datum will point into the given tuple.
 *
 *		When all or most of a tuple's fields need to be extracted,
 *		this routine will be significantly quicker than a loop around
 *		heap_getattr; the loop will become O(N^2) as soon as any
 *		noncacheable attribute offsets are involved.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_deform_tuple(
    tuple: HeapTuple,
    tupleDesc: TupleDesc,
    values: *mut Datum,
    isnull: *mut bool,
) {
    let tup: HeapTupleHeader = (*tuple).t_data;
    let mut cattr: *mut CompactAttribute;
    let hasnulls: bool = HeapTupleHasNulls(tuple);
    let tdesc_natts: c_int = (*tupleDesc).natts;
    let mut natts: c_int; /* number of atts to extract */
    let mut attnum: c_int;
    let tp: *mut c_char; /* ptr to tuple data */
    let mut off: uint32; /* offset in tuple data */
    let bp: *mut uint8 = (&raw mut (*tup).t_bits).cast::<uint8>(); /* ptr to null bitmap in tuple */
    let mut firstNonCacheOffsetAttr: c_int;
    let firstNullAttr: c_int;

    if HeapTupleHeaderIsVersionedDatum(tup) {
        heap_datum_check(tup, tupleDesc);
    }

    natts = HeapTupleHeaderGetNatts(tup);

    /* Did someone forget to call TupleDescFinalize()? */
    Assert!((*tupleDesc).firstNonCachedOffsetAttr >= 0);

    /*
     * In inheritance situations, it is possible that the given tuple actually
     * has more fields than the caller is expecting.  Don't run off the end of
     * the caller's arrays.
     */
    natts = Min(natts, tdesc_natts);
    firstNonCacheOffsetAttr = Min((*tupleDesc).firstNonCachedOffsetAttr, natts);

    if hasnulls {
        firstNullAttr = first_null_attr(bp, natts);

        /*
         * XXX: it'd be nice to use populate_isnull_array() here, but that
         * requires that the isnull array's size is rounded up to the next
         * multiple of 8.  Doing that would require adjusting many locations
         * that allocate the array.
         */
        firstNonCacheOffsetAttr = Min(firstNonCacheOffsetAttr, firstNullAttr);
    } else {
        firstNullAttr = natts;
    }

    tp = (tup as *mut c_char).wrapping_add((*tup).t_hoff as usize);
    attnum = 0;

    if firstNonCacheOffsetAttr > 0 {
        /* #ifdef USE_ASSERT_CHECKING */
        /* In Assert enabled builds, verify attcacheoff is correct */
        let mut offcheck: c_int = 0;
        /* #endif */
        loop {
            *isnull.offset(attnum as isize) = false;
            cattr = TupleDescCompactAttr(tupleDesc, attnum);
            off = (*cattr).attcacheoff as uint32;

            if ASSERT_CHECKING {
                offcheck =
                    att_nominal_alignby(offcheck as usize, (*cattr).attalignby as usize) as c_int;
                Assert!(offcheck == (*cattr).attcacheoff as c_int);
                offcheck = offcheck.wrapping_add((*cattr).attlen as c_int);
            }

            *values.offset(attnum as isize) = fetch_att_noerr(
                tp.wrapping_add(off as usize),
                (*cattr).attbyval,
                (*cattr).attlen as c_int,
            );
            attnum += 1;
            if attnum >= firstNonCacheOffsetAttr {
                break;
            }
        }
        let _ = offcheck;
        off = off.wrapping_add((*cattr).attlen as uint32);
    } else {
        off = 0;
    }

    while attnum < firstNullAttr {
        *isnull.offset(attnum as isize) = false;
        cattr = TupleDescCompactAttr(tupleDesc, attnum);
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
        Assert!(hasnulls);

        if att_isnull(attnum, bp) {
            *values.offset(attnum as isize) = 0 as Datum;
            *isnull.offset(attnum as isize) = true;
            attnum += 1;
            continue;
        }

        *isnull.offset(attnum as isize) = false;
        cattr = TupleDescCompactAttr(tupleDesc, attnum);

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

    /*
     * If tuple doesn't have all the atts indicated by tupleDesc, read the
     * rest as nulls or missing values as appropriate.
     */
    while attnum < tdesc_natts {
        *values.offset(attnum as isize) =
            getmissingattr(tupleDesc, attnum + 1, isnull.offset(attnum as isize));
        attnum += 1;
    }
}

/*
 * heap_freetuple
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_freetuple(htup: HeapTuple) {
    pfree(htup as *mut c_void);
}

/*
 * heap_form_minimal_tuple
 *		construct a MinimalTuple from the given values[] and isnull[] arrays,
 *		which are of the length indicated by tupleDescriptor->natts
 *
 * This is exactly like heap_form_tuple() except that the result is a
 * "minimal" tuple lacking a HeapTupleData header as well as room for system
 * columns.
 *
 * The result is allocated in the current memory context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_form_minimal_tuple(
    tupleDescriptor: TupleDesc,
    values: *const Datum,
    isnull: *const bool,
    extra: Size,
) -> MinimalTuple {
    pg_func!(heap_form_minimal_tuple);
    let tuple: MinimalTuple; /* return tuple */
    let mem: *mut c_char;
    let mut len: Size;
    let data_len: Size;
    let hoff: c_int;
    let mut hasnull: bool = false;
    let numberOfAttributes: c_int = (*tupleDescriptor).natts;

    Assert!(extra == MAXALIGN(extra));

    /*
     * PERF: one pass-by-value column that is not NULL, the tuple of a
     * set-returning function's tuplestore and of a recursive query's work
     * table.  19.0's steps below come to: no bitmap, so the header is
     * MAXALIGN(SizeofMinimalTupleHeader) bytes; the datum's alignment
     * padding is none, the data area starting MAXALIGNed (compute_data_size
     * aligns offset 0, fill_val an address palloc MAXALIGNed); the data is
     * the attlen bytes store_att_byval writes; no infomask bit is set.
     * This writes those bytes: 'extra' and the header zeroed, t_len,
     * t_infomask2 (natts), t_hoff, then the datum.
     */
    if numberOfAttributes == 1 {
        let att: *const CompactAttribute = TupleDescCompactAttr(tupleDescriptor, 0);

        if (*att).attbyval && !*isnull {
            let hoff: Size = MAXALIGN(SizeofMinimalTupleHeader);
            let len: Size = hoff.wrapping_add((*att).attlen as Size);

            mem = palloc(len.wrapping_add(extra)) as *mut c_char;
            if unlikely(extra != 0) {
                memset(mem as *mut c_void, 0, extra);
            }
            tuple = mem.wrapping_add(extra) as MinimalTuple;
            zero_header(tuple as *mut c_char, hoff, hoff);
            (*tuple).t_len = len as uint32;
            (*tuple).t_infomask2 = 1;
            (*tuple).t_hoff = hoff.wrapping_add(MINIMAL_TUPLE_OFFSET) as uint8;
            store_att_byval(
                (tuple as *mut c_char).wrapping_add(hoff),
                *values,
                (*att).attlen as c_int,
            );
            return tuple;
        }
    }

    if numberOfAttributes > MaxTupleAttributeNumber {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_COLUMNS),
            errmsg!(
                "number of columns (%d) exceeds limit (%d)",
                numberOfAttributes,
                MaxTupleAttributeNumber
            )
        );
    }

    /*
     * Check for nulls and determine the size of the data area.
     *
     * PERF: one pass where 19.0 makes two (compute_data_size_inline).
     */
    data_len = compute_data_size_inline(tupleDescriptor, values, isnull, false, &raw mut hasnull);

    /*
     * Determine total space needed
     */
    len = SizeofMinimalTupleHeader;

    if hasnull {
        len = len.wrapping_add(BITMAPLEN(numberOfAttributes) as Size);
    }

    len = MAXALIGN(len); /* align user data safely */
    hoff = len as c_int;

    len = len.wrapping_add(data_len);

    /*
     * Allocate the space needed.
     *
     * PERF: 19.0 allocates with palloc0 and lets heap_fill_tuple write into
     * the zeroed memory.  Here the same size is allocated with palloc and
     * every byte is written once: 'extra' and the header (fields, bitmap and
     * padding up to t_hoff) are zeroed, and fill_tuple_data writes the data
     * area including its padding.  The result is byte for byte the C's.
     */
    mem = palloc(len.wrapping_add(extra)) as *mut c_char;
    if unlikely(extra != 0) {
        memset(mem as *mut c_void, 0, extra);
    }
    tuple = mem.wrapping_add(extra) as MinimalTuple;
    zero_header(
        tuple as *mut c_char,
        hoff as usize,
        MAXALIGN(SizeofMinimalTupleHeader),
    );

    /*
     * And fill in the information.
     */
    (*tuple).t_len = len as uint32;
    /* HeapTupleHeaderSetNatts(tuple, numberOfAttributes) on a zeroed field */
    (*tuple).t_infomask2 = numberOfAttributes as uint16;
    (*tuple).t_hoff = (hoff as Size).wrapping_add(MINIMAL_TUPLE_OFFSET) as uint8;

    {
        let data: *mut c_char = (tuple as *mut c_char).wrapping_add(hoff as usize);
        let end: *mut c_char = data.wrapping_add(data_len);
        let infomask: *mut uint16 = &raw mut (*tuple).t_infomask;

        if hasnull {
            let bit: *mut uint8 = (&raw mut (*tuple).t_bits).cast::<uint8>();

            fill_tuple_data::<true, false>(
                tupleDescriptor,
                values,
                isnull,
                data,
                end,
                infomask,
                bit,
            );
        } else {
            fill_tuple_data::<false, false>(
                tupleDescriptor,
                values,
                isnull,
                data,
                end,
                infomask,
                null_mut(),
            );
        }
    }

    tuple
}

/*
 * heap_free_minimal_tuple
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_free_minimal_tuple(mtup: MinimalTuple) {
    pfree(mtup as *mut c_void);
}

/*
 * heap_copy_minimal_tuple
 *		copy a MinimalTuple
 *
 * The result is allocated in the current memory context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_copy_minimal_tuple(mtup: MinimalTuple, extra: Size) -> MinimalTuple {
    let result: MinimalTuple;
    let mem: *mut c_char;

    Assert!(extra == MAXALIGN(extra));
    mem = palloc(((*mtup).t_len as Size).wrapping_add(extra)) as *mut c_char;
    memset(mem as *mut c_void, 0, extra);
    result = mem.wrapping_add(extra) as MinimalTuple;
    memcpy(
        result as *mut c_void,
        mtup as *const c_void,
        (*mtup).t_len as Size,
    );
    result
}

/*
 * heap_tuple_from_minimal_tuple
 *		create a HeapTuple by copying from a MinimalTuple;
 *		system columns are filled with zeroes
 *
 * The result is allocated in the current memory context.
 * The HeapTuple struct, tuple header, and tuple data are all allocated
 * as a single palloc() block.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_tuple_from_minimal_tuple(mtup: MinimalTuple) -> HeapTuple {
    let result: HeapTuple;
    let len: uint32 = ((*mtup).t_len as Size).wrapping_add(MINIMAL_TUPLE_OFFSET) as uint32;

    result = palloc(HEAPTUPLESIZE.wrapping_add(len as Size)) as HeapTuple;
    (*result).t_len = len;
    ItemPointerSetInvalid(&raw mut (*result).t_self);
    (*result).t_tableOid = InvalidOid;
    (*result).t_data = (result as *mut c_char).wrapping_add(HEAPTUPLESIZE) as HeapTupleHeader;
    memcpy(
        ((*result).t_data as *mut c_char).wrapping_add(MINIMAL_TUPLE_OFFSET) as *mut c_void,
        mtup as *const c_void,
        (*mtup).t_len as Size,
    );
    memset(
        (*result).t_data as *mut c_void,
        0,
        offset_of!(HeapTupleHeaderData, t_infomask2),
    );
    result
}

/*
 * minimal_tuple_from_heap_tuple
 *		create a MinimalTuple by copying from a HeapTuple
 *
 * The result is allocated in the current memory context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn minimal_tuple_from_heap_tuple(
    htup: HeapTuple,
    extra: Size,
) -> MinimalTuple {
    let result: MinimalTuple;
    let mem: *mut c_char;
    let len: uint32;

    Assert!(extra == MAXALIGN(extra));
    Assert!((*htup).t_len as Size > MINIMAL_TUPLE_OFFSET);
    len = ((*htup).t_len as Size).wrapping_sub(MINIMAL_TUPLE_OFFSET) as uint32;
    mem = palloc((len as Size).wrapping_add(extra)) as *mut c_char;
    memset(mem as *mut c_void, 0, extra);
    result = mem.wrapping_add(extra) as MinimalTuple;
    memcpy(
        result as *mut c_void,
        ((*htup).t_data as *mut c_char).wrapping_add(MINIMAL_TUPLE_OFFSET) as *const c_void,
        len as Size,
    );

    /*
     * A minimal tuple won't have the necessary fields to be treated as a
     * datum tuple, so we better reset those fields lest they trigger assert
     * failures at a later point.
     *
     * XXX: It'd be good to call heap_datum_check() before losing the ability
     * to do so, but we don't have the tupledesc, so we can't trivially do so.
     * We could try to fetch the tupledesc from typeid and verify that way?
     * But that's not cheap.
     */
    if HeapTupleHeaderIsDatum((*htup).t_data) {
        /* like HeapTupleHeaderClearDatum() */
        (*result).t_infomask = ((*result).t_infomask as c_int & !HEAP_IS_DATUM) as uint16;
    }

    (*result).t_len = len;
    result
}

/*
 * This mainly exists so JIT can inline the definition, but it's also
 * sometimes useful in debugging sessions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn varsize_any(p: *mut c_void) -> usize {
    VARSIZE_ANY(p)
}
