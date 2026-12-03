/*-------------------------------------------------------------------------
 *
 * detoast.rs
 *	  Retrieve compressed or external variable size attributes.
 *
 * Copyright (c) 2000-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/access/common/detoast.rs
 *
 * Ported from detoast.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(detoast_external_attr(_));
pg_check_decl!(detoast_attr(_));
pg_check_decl!(detoast_attr_slice(_, _, _));
pg_check_decl!(toast_raw_datum_size(_));
pg_check_decl!(toast_datum_size(_));

/* ----------
 * detoast_external_attr -
 *
 *	Public entry point to get back a toasted value from
 *	external source (possibly still in compressed format).
 *
 * This will return a datum that contains all the data internally, ie, not
 * relying on external storage or memory, but it can still be compressed or
 * have a short header.  Note some callers assume that if the input is an
 * EXTERNAL datum, the result will be a pfree'able chunk.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn detoast_external_attr(mut attr: *mut varlena) -> *mut varlena {
    let result: *mut varlena;

    /*
     * It's critical that the stored varlena mask does not allow for toast
     * objects bigger than what can be allocated with palloc; otherwise,
     * buffer overflows can be caused by adversarial toast objects.
     */
    const _: () = assert!(
        VARLENA_EXTSIZE_MASK as Size <= MaxAllocSize,
        "VARLENA_EXTSIZE_MASK is too big"
    );

    if VARATT_IS_EXTERNAL_ONDISK(attr) {
        /*
         * This is an external stored plain value
         */
        result = toast_fetch_datum(attr);
    } else if VARATT_IS_EXTERNAL_INDIRECT(attr) {
        /*
         * This is an indirect pointer --- dereference it
         */
        let mut redirect = MaybeUninit::<varatt_indirect>::uninit();

        VARATT_EXTERNAL_GET_POINTER(redirect.as_mut_ptr(), attr);
        attr = (*redirect.as_ptr()).pointer;

        /* nested indirect Datums aren't allowed */
        Assert!(!VARATT_IS_EXTERNAL_INDIRECT(attr));

        /* recurse if value is still external in some other way */
        if VARATT_IS_EXTERNAL(attr) {
            return detoast_external_attr(attr);
        }

        /*
         * Copy into the caller's memory context, in case caller tries to
         * pfree the result.
         */
        result = palloc(VARSIZE_ANY(attr)) as *mut varlena;
        memcpy(
            result as *mut c_void,
            attr as *const c_void,
            VARSIZE_ANY(attr),
        );
    } else if VARATT_IS_EXTERNAL_EXPANDED(attr) {
        /*
         * This is an expanded-object pointer --- get flat format
         */
        let eoh: *mut ExpandedObjectHeader;
        let resultsize: Size;

        eoh = DatumGetEOHP(PointerGetDatum(attr));
        resultsize = EOH_get_flat_size(eoh);
        result = palloc(resultsize) as *mut varlena;
        EOH_flatten_into(eoh, result as *mut c_void, resultsize);
    } else {
        /*
         * This is a plain value inside of the main tuple - why am I called?
         */
        result = attr;
    }

    result
}

/* ----------
 * detoast_attr -
 *
 *	Public entry point to get back a toasted value from compression
 *	or external storage.  The result is always non-extended varlena form.
 *
 * Note some callers assume that if the input is an EXTERNAL or COMPRESSED
 * datum, the result will be a pfree'able chunk.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn detoast_attr(mut attr: *mut varlena) -> *mut varlena {
    if VARATT_IS_EXTERNAL_ONDISK(attr) {
        /*
         * This is an externally stored datum --- fetch it back from there
         */
        attr = toast_fetch_datum(attr);
        /* If it's compressed, decompress it */
        if VARATT_IS_COMPRESSED(attr) {
            let tmp: *mut varlena = attr;

            attr = toast_decompress_datum(tmp);
            pfree(tmp as *mut c_void);
        }
    } else if VARATT_IS_EXTERNAL_INDIRECT(attr) {
        /*
         * This is an indirect pointer --- dereference it
         */
        let mut redirect = MaybeUninit::<varatt_indirect>::uninit();

        VARATT_EXTERNAL_GET_POINTER(redirect.as_mut_ptr(), attr);
        attr = (*redirect.as_ptr()).pointer;

        /* nested indirect Datums aren't allowed */
        Assert!(!VARATT_IS_EXTERNAL_INDIRECT(attr));

        /* recurse in case value is still extended in some other way */
        attr = detoast_attr(attr);

        /* if it isn't, we'd better copy it */
        if core::ptr::eq(attr, (*redirect.as_ptr()).pointer) {
            let result: *mut varlena;

            result = palloc(VARSIZE_ANY(attr)) as *mut varlena;
            memcpy(
                result as *mut c_void,
                attr as *const c_void,
                VARSIZE_ANY(attr),
            );
            attr = result;
        }
    } else if VARATT_IS_EXTERNAL_EXPANDED(attr) {
        /*
         * This is an expanded-object pointer --- get flat format
         */
        attr = detoast_external_attr(attr);
        /* flatteners are not allowed to produce compressed/short output */
        Assert!(!VARATT_IS_EXTENDED(attr));
    } else if VARATT_IS_COMPRESSED(attr) {
        /*
         * This is a compressed value inside of the main tuple
         */
        attr = toast_decompress_datum(attr);
    } else if VARATT_IS_SHORT(attr) {
        /*
         * This is a short-header varlena --- convert to 4-byte header format
         */
        let data_size: Size = VARSIZE_SHORT(attr).wrapping_sub(VARHDRSZ_SHORT);
        let new_size: Size = data_size.wrapping_add(VARHDRSZ as Size);
        let new_attr: *mut varlena;

        new_attr = palloc(new_size) as *mut varlena;
        SET_VARSIZE(new_attr, new_size);
        memcpy(
            VARDATA(new_attr) as *mut c_void,
            VARDATA_SHORT(attr) as *const c_void,
            data_size,
        );
        attr = new_attr;
    }

    attr
}

/* ----------
 * detoast_attr_slice -
 *
 *		Public entry point to get back part of a toasted value
 *		from compression or external storage.
 *
 * sliceoffset is where to start (zero or more)
 * If slicelength < 0, return everything beyond sliceoffset
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn detoast_attr_slice(
    attr: *mut varlena,
    mut sliceoffset: int32,
    mut slicelength: int32,
) -> *mut varlena {
    pg_func!(detoast_attr_slice);
    let mut preslice: *mut varlena;
    let result: *mut varlena;
    let attrdata: *mut c_char;
    let mut slicelimit: int32 = 0; /* uninitialized in the C */
    let attrsize: int32;

    if sliceoffset < 0 {
        elog!(ERROR, "invalid sliceoffset: %d", sliceoffset);
    }

    /*
     * Compute slicelimit = offset + length, or -1 if we must fetch all of the
     * value.  In case of integer overflow, we must fetch all.
     */
    if slicelength < 0 {
        slicelimit = -1;
    } else if pg_add_s32_overflow(sliceoffset, slicelength, &raw mut slicelimit) {
        slicelimit = -1;
        slicelength = slicelimit;
    }

    if VARATT_IS_EXTERNAL_ONDISK(attr) {
        let mut toast_pointer = MaybeUninit::<varatt_external>::uninit();

        VARATT_EXTERNAL_GET_POINTER(toast_pointer.as_mut_ptr(), attr);

        /* fast path for non-compressed external datums */
        if !VARATT_EXTERNAL_IS_COMPRESSED(toast_pointer.assume_init()) {
            return toast_fetch_datum_slice(attr, sliceoffset, slicelength);
        }

        /*
         * For compressed values, we need to fetch enough slices to decompress
         * at least the requested part (when a prefix is requested).
         * Otherwise, just fetch all slices.
         */
        if slicelimit >= 0 {
            let mut max_size: int32 =
                VARATT_EXTERNAL_GET_EXTSIZE(toast_pointer.assume_init()) as int32;

            /*
             * Determine maximum amount of compressed data needed for a prefix
             * of a given length (after decompression).
             *
             * At least for now, if it's LZ4 data, we'll have to fetch the
             * whole thing, because there doesn't seem to be an API call to
             * determine how much compressed data we need to be sure of being
             * able to decompress the required slice.
             */
            if VARATT_EXTERNAL_GET_COMPRESS_METHOD(toast_pointer.assume_init())
                == TOAST_PGLZ_COMPRESSION_ID as uint32
            {
                max_size = pglz_maximum_compressed_size(slicelimit, max_size);
            }

            /*
             * Fetch enough compressed slices (compressed marker will get set
             * automatically).
             */
            preslice = toast_fetch_datum_slice(attr, 0, max_size);
        } else {
            preslice = toast_fetch_datum(attr);
        }
    } else if VARATT_IS_EXTERNAL_INDIRECT(attr) {
        let mut redirect = MaybeUninit::<varatt_indirect>::uninit();

        VARATT_EXTERNAL_GET_POINTER(redirect.as_mut_ptr(), attr);

        /* nested indirect Datums aren't allowed */
        Assert!(!VARATT_IS_EXTERNAL_INDIRECT((*redirect.as_ptr()).pointer));

        return detoast_attr_slice((*redirect.as_ptr()).pointer, sliceoffset, slicelength);
    } else if VARATT_IS_EXTERNAL_EXPANDED(attr) {
        /* pass it off to detoast_external_attr to flatten */
        preslice = detoast_external_attr(attr);
    } else {
        preslice = attr;
    }

    Assert!(!VARATT_IS_EXTERNAL(preslice));

    if VARATT_IS_COMPRESSED(preslice) {
        let tmp: *mut varlena = preslice;

        /* Decompress enough to encompass the slice and the offset */
        if slicelimit >= 0 {
            preslice = toast_decompress_datum_slice(tmp, slicelimit);
        } else {
            preslice = toast_decompress_datum(tmp);
        }

        if tmp != attr {
            pfree(tmp as *mut c_void);
        }
    }

    if VARATT_IS_SHORT(preslice) {
        attrdata = VARDATA_SHORT(preslice);
        attrsize = VARSIZE_SHORT(preslice).wrapping_sub(VARHDRSZ_SHORT) as int32;
    } else {
        attrdata = VARDATA(preslice);
        attrsize = VARSIZE(preslice).wrapping_sub(VARHDRSZ as Size) as int32;
    }

    /* slicing of datum for compressed cases and plain value */

    if sliceoffset >= attrsize {
        sliceoffset = 0;
        slicelength = 0;
    } else if slicelength < 0 || slicelimit > attrsize {
        slicelength = attrsize.wrapping_sub(sliceoffset);
    }

    result = palloc(slicelength.wrapping_add(VARHDRSZ) as Size) as *mut varlena;
    SET_VARSIZE(result, slicelength.wrapping_add(VARHDRSZ) as Size);

    memcpy(
        VARDATA(result) as *mut c_void,
        attrdata.wrapping_offset(sliceoffset as isize) as *const c_void,
        slicelength as Size,
    );

    if preslice != attr {
        pfree(preslice as *mut c_void);
    }

    result
}

/* ----------
 * toast_fetch_datum -
 *
 *	Reconstruct an in memory Datum from the chunks saved
 *	in the toast relation
 * ----------
 */
unsafe fn toast_fetch_datum(attr: *mut varlena) -> *mut varlena {
    pg_func!(toast_fetch_datum);
    let toastrel: Relation;
    let result: *mut varlena;
    let mut toast_pointer = MaybeUninit::<varatt_external>::uninit();
    let attrsize: int32;

    if !VARATT_IS_EXTERNAL_ONDISK(attr) {
        elog!(
            ERROR,
            "toast_fetch_datum shouldn't be called for non-ondisk datums"
        );
    }

    /* Must copy to access aligned fields */
    VARATT_EXTERNAL_GET_POINTER(toast_pointer.as_mut_ptr(), attr);
    let toast_pointer: varatt_external = toast_pointer.assume_init();

    attrsize = VARATT_EXTERNAL_GET_EXTSIZE(toast_pointer) as int32;

    result = palloc(attrsize.wrapping_add(VARHDRSZ) as Size) as *mut varlena;

    if VARATT_EXTERNAL_IS_COMPRESSED(toast_pointer) {
        SET_VARSIZE_COMPRESSED(result, attrsize.wrapping_add(VARHDRSZ) as Size);
    } else {
        SET_VARSIZE(result, attrsize.wrapping_add(VARHDRSZ) as Size);
    }

    if attrsize == 0 {
        return result; /* Probably shouldn't happen, but just in
         * case. */
    }

    /*
     * Open the toast relation and its indexes
     */
    toastrel = table_open(toast_pointer.va_toastrelid, AccessShareLock as LOCKMODE);

    /* Fetch all chunks */
    table_relation_fetch_toast_slice(
        toastrel,
        toast_pointer.va_valueid,
        attrsize,
        0,
        attrsize,
        result,
    );

    /* Close toast table */
    table_close(toastrel, AccessShareLock as LOCKMODE);

    result
}

/* ----------
 * toast_fetch_datum_slice -
 *
 *	Reconstruct a segment of a Datum from the chunks saved
 *	in the toast relation
 *
 *	Note that this function supports non-compressed external datums
 *	and compressed external datums (in which case the requested slice
 *	has to be a prefix, i.e. sliceoffset has to be 0).
 * ----------
 */
unsafe fn toast_fetch_datum_slice(
    attr: *mut varlena,
    mut sliceoffset: int32,
    mut slicelength: int32,
) -> *mut varlena {
    pg_func!(toast_fetch_datum_slice);
    let toastrel: Relation;
    let result: *mut varlena;
    let mut toast_pointer = MaybeUninit::<varatt_external>::uninit();
    let attrsize: int32;

    if !VARATT_IS_EXTERNAL_ONDISK(attr) {
        elog!(
            ERROR,
            "toast_fetch_datum_slice shouldn't be called for non-ondisk datums"
        );
    }

    /* Must copy to access aligned fields */
    VARATT_EXTERNAL_GET_POINTER(toast_pointer.as_mut_ptr(), attr);
    let toast_pointer: varatt_external = toast_pointer.assume_init();

    /*
     * It's nonsense to fetch slices of a compressed datum unless when it's a
     * prefix -- this isn't lo_* we can't return a compressed datum which is
     * meaningful to toast later.
     */
    Assert!(!VARATT_EXTERNAL_IS_COMPRESSED(toast_pointer) || 0 == sliceoffset);

    attrsize = VARATT_EXTERNAL_GET_EXTSIZE(toast_pointer) as int32;

    if sliceoffset >= attrsize {
        sliceoffset = 0;
        slicelength = 0;
    }

    /*
     * When fetching a prefix of a compressed external datum, account for the
     * space required by va_tcinfo, which is stored at the beginning as an
     * int32 value.
     */
    if VARATT_EXTERNAL_IS_COMPRESSED(toast_pointer) && slicelength > 0 {
        slicelength = (slicelength as Size).wrapping_add(size_of::<int32>()) as int32;
    }

    /*
     * Adjust length request if needed.  (Note: our sole caller,
     * detoast_attr_slice, protects us against sliceoffset + slicelength
     * overflowing.)
     */
    if (sliceoffset.wrapping_add(slicelength)) > attrsize || slicelength < 0 {
        slicelength = attrsize.wrapping_sub(sliceoffset);
    }

    result = palloc(slicelength.wrapping_add(VARHDRSZ) as Size) as *mut varlena;

    if VARATT_EXTERNAL_IS_COMPRESSED(toast_pointer) {
        SET_VARSIZE_COMPRESSED(result, slicelength.wrapping_add(VARHDRSZ) as Size);
    } else {
        SET_VARSIZE(result, slicelength.wrapping_add(VARHDRSZ) as Size);
    }

    if slicelength == 0 {
        return result; /* Can save a lot of work at this point! */
    }

    /* Open the toast relation */
    toastrel = table_open(toast_pointer.va_toastrelid, AccessShareLock as LOCKMODE);

    /* Fetch all chunks */
    table_relation_fetch_toast_slice(
        toastrel,
        toast_pointer.va_valueid,
        attrsize,
        sliceoffset,
        slicelength,
        result,
    );

    /* Close toast table */
    table_close(toastrel, AccessShareLock as LOCKMODE);

    result
}

/* ----------
 * toast_decompress_datum -
 *
 * Decompress a compressed version of a varlena datum
 */
unsafe fn toast_decompress_datum(attr: *mut varlena) -> *mut varlena {
    pg_func!(toast_decompress_datum);
    let cmid: ToastCompressionId;

    Assert!(VARATT_IS_COMPRESSED(attr));

    /*
     * Fetch the compression method id stored in the compression header and
     * decompress the data using the appropriate decompression routine.
     */
    cmid = TOAST_COMPRESS_METHOD(attr) as ToastCompressionId;
    match cmid {
        TOAST_PGLZ_COMPRESSION_ID => pglz_decompress_datum(attr),
        TOAST_LZ4_COMPRESSION_ID => lz4_decompress_datum(attr),
        _ => {
            elog!(ERROR, "invalid compression method id %d", cmid as c_int);
            /* return NULL;		/* keep compiler quiet */ */
        }
    }
}

/* ----------
 * toast_decompress_datum_slice -
 *
 * Decompress the front of a compressed version of a varlena datum.
 * offset handling happens in detoast_attr_slice.
 * Here we just decompress a slice from the front.
 */
unsafe fn toast_decompress_datum_slice(attr: *mut varlena, slicelength: int32) -> *mut varlena {
    pg_func!(toast_decompress_datum_slice);
    let cmid: ToastCompressionId;

    Assert!(VARATT_IS_COMPRESSED(attr));

    /*
     * Some callers may pass a slicelength that's more than the actual
     * decompressed size.  If so, just decompress normally.  This avoids
     * possibly allocating a larger-than-necessary result object, and may be
     * faster and/or more robust as well.  Notably, some versions of liblz4
     * have been seen to give wrong results if passed an output size that is
     * more than the data's true decompressed size.
     */
    if slicelength as uint32 >= TOAST_COMPRESS_EXTSIZE(attr) {
        return toast_decompress_datum(attr);
    }

    /*
     * Fetch the compression method id stored in the compression header and
     * decompress the data slice using the appropriate decompression routine.
     */
    cmid = TOAST_COMPRESS_METHOD(attr) as ToastCompressionId;
    match cmid {
        TOAST_PGLZ_COMPRESSION_ID => pglz_decompress_datum_slice(attr, slicelength),
        TOAST_LZ4_COMPRESSION_ID => lz4_decompress_datum_slice(attr, slicelength),
        _ => {
            elog!(ERROR, "invalid compression method id %d", cmid as c_int);
            /* return NULL;		/* keep compiler quiet */ */
        }
    }
}

/* ----------
 * toast_raw_datum_size -
 *
 *	Return the raw (detoasted) size of a varlena datum
 *	(including the VARHDRSZ header)
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_raw_datum_size(value: Datum) -> Size {
    let attr: *mut varlena = DatumGetPointer(value) as *mut varlena;
    let result: Size;

    if VARATT_IS_EXTERNAL_ONDISK(attr) {
        /* va_rawsize is the size of the original datum -- including header */
        let mut toast_pointer = MaybeUninit::<varatt_external>::uninit();

        VARATT_EXTERNAL_GET_POINTER(toast_pointer.as_mut_ptr(), attr);
        result = (*toast_pointer.as_ptr()).va_rawsize as Size;
    } else if VARATT_IS_EXTERNAL_INDIRECT(attr) {
        let mut toast_pointer = MaybeUninit::<varatt_indirect>::uninit();

        VARATT_EXTERNAL_GET_POINTER(toast_pointer.as_mut_ptr(), attr);

        /* nested indirect Datums aren't allowed */
        Assert!(!VARATT_IS_EXTERNAL_INDIRECT(
            (*toast_pointer.as_ptr()).pointer
        ));

        return toast_raw_datum_size(PointerGetDatum((*toast_pointer.as_ptr()).pointer));
    } else if VARATT_IS_EXTERNAL_EXPANDED(attr) {
        result = EOH_get_flat_size(DatumGetEOHP(value));
    } else if VARATT_IS_COMPRESSED(attr) {
        /* here, va_rawsize is just the payload size */
        result = VARDATA_COMPRESSED_GET_EXTSIZE(attr).wrapping_add(VARHDRSZ as Size);
    } else if VARATT_IS_SHORT(attr) {
        /*
         * we have to normalize the header length to VARHDRSZ or else the
         * callers of this function will be confused.
         */
        result = VARSIZE_SHORT(attr)
            .wrapping_sub(VARHDRSZ_SHORT)
            .wrapping_add(VARHDRSZ as Size);
    } else {
        /* plain untoasted datum */
        result = VARSIZE(attr);
    }
    result
}

/* ----------
 * toast_datum_size
 *
 *	Return the physical storage size (possibly compressed) of a varlena datum
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_datum_size(value: Datum) -> Size {
    let attr: *mut varlena = DatumGetPointer(value) as *mut varlena;
    let result: Size;

    if VARATT_IS_EXTERNAL_ONDISK(attr) {
        /*
         * Attribute is stored externally - return the extsize whether
         * compressed or not.  We do not count the size of the toast pointer
         * ... should we?
         */
        let mut toast_pointer = MaybeUninit::<varatt_external>::uninit();

        VARATT_EXTERNAL_GET_POINTER(toast_pointer.as_mut_ptr(), attr);
        result = VARATT_EXTERNAL_GET_EXTSIZE(toast_pointer.assume_init());
    } else if VARATT_IS_EXTERNAL_INDIRECT(attr) {
        let mut toast_pointer = MaybeUninit::<varatt_indirect>::uninit();

        VARATT_EXTERNAL_GET_POINTER(toast_pointer.as_mut_ptr(), attr);

        /* nested indirect Datums aren't allowed */
        Assert!(!VARATT_IS_EXTERNAL_INDIRECT(attr));

        return toast_datum_size(PointerGetDatum((*toast_pointer.as_ptr()).pointer));
    } else if VARATT_IS_EXTERNAL_EXPANDED(attr) {
        result = EOH_get_flat_size(DatumGetEOHP(value));
    } else if VARATT_IS_SHORT(attr) {
        result = VARSIZE_SHORT(attr);
    } else {
        /*
         * Attribute is stored inline either compressed or not, just calculate
         * the size of the datum in either case.
         */
        result = VARSIZE(attr);
    }
    result
}
