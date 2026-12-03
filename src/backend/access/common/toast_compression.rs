/*-------------------------------------------------------------------------
 *
 * toast_compression.rs
 *	  Functions for toast compression.
 *
 * Copyright (c) 2021-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/common/toast_compression.rs
 *
 * Ported from toast_compression.c.
 *
 * VARSIZE(), VARDATA_COMPRESSED_GET_EXTSIZE() and VARSIZE_ANY_EXHDR() return
 * Size in the C (19.0's varatt.h has them as inline functions); their twins
 * return Size too, and each use converts it where the C does (to the int32 or int a callee takes, or
 * within the size_t sum palloc gets).
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(pglz_compress_datum(_));
pg_check_decl!(pglz_decompress_datum(_));
pg_check_decl!(pglz_decompress_datum_slice(_, _));
pg_check_decl!(lz4_compress_datum(_));
pg_check_decl!(lz4_decompress_datum(_));
pg_check_decl!(lz4_decompress_datum_slice(_, _));
pg_check_decl!(toast_get_compression_id(_));
pg_check_decl!(CompressionNameToMethod(_));
pg_check_decl!(GetCompressionMethodName(_));

/* GUC */
/* DEFAULT_TOAST_COMPRESSION is a char literal, an int in C */
#[unsafe(no_mangle)]
pub static mut default_toast_compression: c_int = DEFAULT_TOAST_COMPRESSION as c_int;

/* default_toast_compression has the type access/toast_compression.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::default_toast_compression,
            &raw mut default_toast_compression,
        ];
    }
};

/*
 * #define NO_COMPRESSION_SUPPORT(method) \
 *	ereport(ERROR, \
 *			(errcode(ERRCODE_FEATURE_NOT_SUPPORTED), \
 *			 errmsg("compression method %s not supported", method), \
 *			 errdetail("This functionality requires the server to be built with %s support.", method)))
 *
 * Every use passes the literal "lz4"; the caller's pg_func! names the
 * function, as __func__ does in the expansion.
 */
#[cfg(not(USE_LZ4))]
macro_rules! NO_COMPRESSION_SUPPORT {
    ($method:expr) => {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("compression method %s not supported", $method),
            errdetail!(
                "This functionality requires the server to be built with %s support.",
                $method
            )
        )
    };
}

/*
 * Compress a varlena using PGLZ.
 *
 * Returns the compressed varlena, or NULL if compression fails.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pglz_compress_datum(value: *const varlena) -> *mut varlena {
    let valsize: int32;
    let len: int32;
    #[allow(unused_assignments)] /* the C's initializer */ let mut tmp: *mut varlena = null_mut();

    valsize = VARSIZE_ANY_EXHDR(value) as int32;

    /*
     * No point in wasting a palloc cycle if value size is outside the allowed
     * range for compression.
     */
    if valsize < (*PGLZ_strategy_default).min_input_size
        || valsize > (*PGLZ_strategy_default).max_input_size
    {
        return null_mut();
    }

    /*
     * Figure out the maximum possible size of the pglz output, add the bytes
     * that will be needed for varlena overhead, and allocate that amount.
     *
     * VARSIZE_ANY_EXHDR's refusal to return values higher than 1GB are what
     * protect this addition from wraparound; the PGLZ strategy doesn't
     * provide a useful backstop.
     */
    /* int + size_t: computed in size_t */
    tmp = palloc((PGLZ_MAX_OUTPUT(valsize) as Size).wrapping_add(VARHDRSZ_COMPRESSED))
        as *mut varlena;

    len = pglz_compress(
        VARDATA_ANY(value),
        valsize,
        (tmp as *mut c_char).add(VARHDRSZ_COMPRESSED),
        null_mut(),
    );
    if len < 0 {
        pfree(tmp as *mut c_void);
        return null_mut();
    }

    SET_VARSIZE_COMPRESSED(tmp, (len as Size).wrapping_add(VARHDRSZ_COMPRESSED));

    tmp
}

/*
 * Decompress a varlena that was compressed using PGLZ.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pglz_decompress_datum(value: *const varlena) -> *mut varlena {
    pg_func!(pglz_decompress_datum);
    let result: *mut varlena;
    let rawsize: int32;

    /*
     * Allocate memory for the uncompressed data.  VARLENA_EXTSIZE_MASK
     * protects this against overflow.
     */
    /* Size + int in the C: at most 2^30 + 3, computed in size_t */
    result = palloc(VARDATA_COMPRESSED_GET_EXTSIZE(value).wrapping_add(VARHDRSZ as Size))
        as *mut varlena;

    /* decompress the data */
    /* Size - size_t: computed in size_t, converted to int32 */
    rawsize = pglz_decompress(
        (value as *const c_char).add(VARHDRSZ_COMPRESSED),
        VARSIZE(value).wrapping_sub(VARHDRSZ_COMPRESSED) as int32,
        VARDATA(result),
        VARDATA_COMPRESSED_GET_EXTSIZE(value) as int32,
        true,
    );
    if rawsize < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg_internal!("compressed pglz data is corrupt")
        );
    }

    SET_VARSIZE(result, rawsize.wrapping_add(VARHDRSZ) as Size);

    result
}

/*
 * Decompress part of a varlena that was compressed using PGLZ.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pglz_decompress_datum_slice(
    value: *const varlena,
    slicelength: int32,
) -> *mut varlena {
    pg_func!(pglz_decompress_datum_slice);
    let result: *mut varlena;
    let rawsize: int32;

    /*
     * Allocate memory for the uncompressed data.  Caller must have checked
     * the requested size, but verify.
     */
    if !AllocSizeIsValid(slicelength as Size) {
        elog!(ERROR, "value is too big");
    }
    /* int32 + int32, converted to Size */
    result = palloc(slicelength.wrapping_add(VARHDRSZ) as Size) as *mut varlena;

    /* decompress the data */
    rawsize = pglz_decompress(
        (value as *const c_char).add(VARHDRSZ_COMPRESSED),
        VARSIZE(value).wrapping_sub(VARHDRSZ_COMPRESSED) as int32,
        VARDATA(result),
        slicelength,
        false,
    );
    if rawsize < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg_internal!("compressed pglz data is corrupt")
        );
    }

    SET_VARSIZE(result, rawsize.wrapping_add(VARHDRSZ) as Size);

    result
}

/*
 * Compress a varlena using LZ4.
 *
 * Returns the compressed varlena, or NULL if compression fails.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn lz4_compress_datum(value: *const varlena) -> *mut varlena {
    pg_func!(lz4_compress_datum);
    #[cfg(not(USE_LZ4))]
    {
        NO_COMPRESSION_SUPPORT!(c"lz4".as_ptr());
        #[allow(unreachable_code)]
        return null_mut(); /* keep compiler quiet */
    }
    #[cfg(USE_LZ4)]
    {
        let valsize: int32;
        let len: int32;
        let max_size: int32;
        #[allow(unused_assignments)] /* the C's initializer */ let mut tmp: *mut varlena =
            null_mut();

        valsize = VARSIZE_ANY_EXHDR(value) as int32;

        /*
         * Figure out the maximum possible size of the LZ4 output, add the bytes
         * that will be needed for varlena overhead, and allocate that amount.
         *
         * The current (2026) definition of LZ4_compressBound cannot yield a value
         * that can wrap-around the VARHDRSZ_COMPRESSED addition in 32-bit
         * machines, but we have no way to prevent future LZ4 development (or a
         * malicious LZ4 library) from changing that, so verify.
         */
        max_size = LZ4_compressBound(valsize);
        if !AllocSizeIsValid(max_size as Size) {
            elog!(ERROR, "toast object size is too big");
        }
        /* int32 + size_t: computed in size_t */
        tmp = palloc((max_size as Size).wrapping_add(VARHDRSZ_COMPRESSED)) as *mut varlena;

        len = LZ4_compress_default(
            VARDATA_ANY(value),
            (tmp as *mut c_char).add(VARHDRSZ_COMPRESSED),
            valsize,
            max_size,
        );
        if len <= 0 {
            elog!(ERROR, "lz4 compression failed");
        }

        /* data is incompressible so just free the memory and return NULL */
        if len > valsize {
            pfree(tmp as *mut c_void);
            return null_mut();
        }

        SET_VARSIZE_COMPRESSED(tmp, (len as Size).wrapping_add(VARHDRSZ_COMPRESSED));

        tmp
    }
}

/*
 * Decompress a varlena that was compressed using LZ4.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn lz4_decompress_datum(value: *const varlena) -> *mut varlena {
    pg_func!(lz4_decompress_datum);
    #[cfg(not(USE_LZ4))]
    {
        NO_COMPRESSION_SUPPORT!(c"lz4".as_ptr());
        #[allow(unreachable_code)]
        return null_mut(); /* keep compiler quiet */
    }
    #[cfg(USE_LZ4)]
    {
        let rawsize: int32;
        let result: *mut varlena;

        /*
         * Allocate memory for the uncompressed data.  VARLENA_EXTSIZE_MASK
         * protects this against overflow.
         */
        Assert!(AllocSizeIsValid(VARDATA_COMPRESSED_GET_EXTSIZE(value)));
        /* Size + int in the C: at most 2^30 + 3, computed in size_t */
        result = palloc(VARDATA_COMPRESSED_GET_EXTSIZE(value).wrapping_add(VARHDRSZ as Size))
            as *mut varlena;

        /* decompress the data */
        rawsize = LZ4_decompress_safe(
            (value as *const c_char).add(VARHDRSZ_COMPRESSED),
            VARDATA(result),
            VARSIZE(value).wrapping_sub(VARHDRSZ_COMPRESSED) as c_int,
            VARDATA_COMPRESSED_GET_EXTSIZE(value) as c_int,
        );
        if rawsize < 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg_internal!("compressed lz4 data is corrupt")
            );
        }

        SET_VARSIZE(result, rawsize.wrapping_add(VARHDRSZ) as Size);

        result
    }
}

/*
 * Decompress part of a varlena that was compressed using LZ4.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn lz4_decompress_datum_slice(
    value: *const varlena,
    slicelength: int32,
) -> *mut varlena {
    pg_func!(lz4_decompress_datum_slice);
    #[cfg(not(USE_LZ4))]
    {
        NO_COMPRESSION_SUPPORT!(c"lz4".as_ptr());
        #[allow(unreachable_code)]
        return null_mut(); /* keep compiler quiet */
    }
    #[cfg(USE_LZ4)]
    {
        let rawsize: int32;
        let result: *mut varlena;

        /* slice decompression not supported prior to 1.8.3 */
        if LZ4_versionNumber() < 10803 {
            return lz4_decompress_datum(value);
        }

        /*
         * Allocate memory for the uncompressed data.  Caller must have checked
         * the requested size, but verify.
         */
        if !AllocSizeIsValid(slicelength as Size) {
            elog!(ERROR, "toast object size is too big");
        }
        /* int32 + int32, converted to Size */
        result = palloc(slicelength.wrapping_add(VARHDRSZ) as Size) as *mut varlena;

        /* decompress the data */
        rawsize = LZ4_decompress_safe_partial(
            (value as *const c_char).add(VARHDRSZ_COMPRESSED),
            VARDATA(result),
            VARSIZE(value).wrapping_sub(VARHDRSZ_COMPRESSED) as c_int,
            slicelength,
            slicelength,
        );
        if rawsize < 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg_internal!("compressed lz4 data is corrupt")
            );
        }

        SET_VARSIZE(result, rawsize.wrapping_add(VARHDRSZ) as Size);

        result
    }
}

/*
 * Extract compression ID from a varlena.
 *
 * Returns TOAST_INVALID_COMPRESSION_ID if the varlena is not compressed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn toast_get_compression_id(attr: *mut varlena) -> ToastCompressionId {
    let mut cmid: ToastCompressionId = TOAST_INVALID_COMPRESSION_ID;

    /*
     * If it is stored externally then fetch the compression method id from
     * the external toast pointer.  If compressed inline, fetch it from the
     * toast compression header.
     */
    if VARATT_IS_EXTERNAL_ONDISK(attr) {
        let mut toast_pointer: MaybeUninit<varatt_external> = MaybeUninit::uninit();

        VARATT_EXTERNAL_GET_POINTER(toast_pointer.as_mut_ptr(), attr);

        if VARATT_EXTERNAL_IS_COMPRESSED(toast_pointer.assume_init()) {
            /* the uint32 is converted to the enum's unsigned int */
            cmid = VARATT_EXTERNAL_GET_COMPRESS_METHOD(toast_pointer.assume_init())
                as ToastCompressionId;
        }
    } else if VARATT_IS_COMPRESSED(attr) {
        cmid = VARDATA_COMPRESSED_GET_COMPRESS_METHOD(attr) as ToastCompressionId;
    }

    cmid
}

/*
 * CompressionNameToMethod - Get compression method from compression name
 *
 * Search in the available built-in methods.  If the compression not found
 * in the built-in methods then return InvalidCompressionMethod.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CompressionNameToMethod(compression: *const c_char) -> c_char {
    pg_func!(CompressionNameToMethod);
    if strcmp(compression, c"pglz".as_ptr()) == 0 {
        return TOAST_PGLZ_COMPRESSION as c_char;
    } else if strcmp(compression, c"lz4".as_ptr()) == 0 {
        #[cfg(not(USE_LZ4))]
        NO_COMPRESSION_SUPPORT!(c"lz4".as_ptr());
        #[allow(unreachable_code)] /* without USE_LZ4, after an error */
        return TOAST_LZ4_COMPRESSION as c_char;
    }

    InvalidCompressionMethod as c_char
}

/*
 * GetCompressionMethodName - Get compression method name
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetCompressionMethodName(method: c_char) -> *const c_char {
    pg_func!(GetCompressionMethodName);
    match method {
        x if x == TOAST_PGLZ_COMPRESSION as c_char => c"pglz".as_ptr(),
        x if x == TOAST_LZ4_COMPRESSION as c_char => c"lz4".as_ptr(),
        _ => {
            /* the char is promoted to int for %c */
            elog!(ERROR, "invalid compression method %c", method as c_int);
            #[allow(unreachable_code)]
            null_mut() /* keep compiler quiet */
        }
    }
}
