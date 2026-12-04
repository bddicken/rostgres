/*-------------------------------------------------------------------------
 *
 * basebackup_gzip.rs
 *	  Basebackup sink implementing gzip compression.
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/backup/basebackup_gzip.rs
 *
 * Ported from basebackup_gzip.c.
 *
 * The C's #ifdef HAVE_LIBZ is cfg(HAVE_LIBZ) (a configuration cfg of
 * pg_sys, passed on by this crate's build script), which also gives the
 * <zlib.h> declarations in pg_sys.
 *
 *-------------------------------------------------------------------------
 */

#[allow(unused_imports)]
use core::ffi::*;
#[cfg(HAVE_LIBZ)]
use core::mem::{align_of, offset_of, size_of};

#[cfg(HAVE_LIBZ)]
use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(bbsink_gzip_new(_, _));

#[cfg(HAVE_LIBZ)]
#[repr(C)]
struct bbsink_gzip {
    /* Common information for all types of sink. */
    base: bbsink,

    /* Compression level. */
    compresslevel: c_int,

    /* Compressed data stream. */
    zstream: z_stream,

    /* Number of bytes staged in output buffer. */
    bytes_written: usize,

    /* Has the zstream been initialized? */
    zstream_initialized: bool,
}

/*
 * The layout of the C's struct (sizeof/offsetof of the C, arm64 macOS,
 * zlib 1.2.12: a z_stream of 112 bytes).
 */
#[cfg(HAVE_LIBZ)]
const _: () = assert!(align_of::<bbsink_gzip>() == 8);
#[cfg(HAVE_LIBZ)]
const _: () = assert!(offset_of!(bbsink_gzip, base) == 0);
#[cfg(HAVE_LIBZ)]
const _: () = assert!(offset_of!(bbsink_gzip, compresslevel) == 40);
#[cfg(HAVE_LIBZ)]
const _: () = assert!(offset_of!(bbsink_gzip, zstream) == 48);
#[cfg(HAVE_LIBZ)]
const _: () = assert!(offset_of!(bbsink_gzip, bytes_written) == 48 + size_of::<z_stream>());
#[cfg(HAVE_LIBZ)]
const _: () = assert!(offset_of!(bbsink_gzip, zstream_initialized) == 56 + size_of::<z_stream>());
#[cfg(HAVE_LIBZ)]
const _: () = assert!(size_of::<bbsink_gzip>() == 64 + size_of::<z_stream>());

/*
 * The bbsink_gzip_* callbacks, gzip_palloc and gzip_pfree are static in the
 * C, but their addresses are stored in function pointers (the table below,
 * and the z_stream's zalloc and zfree), so they have the C ABI.
 */
#[cfg(HAVE_LIBZ)]
static bbsink_gzip_ops: bbsink_ops = bbsink_ops {
    begin_backup: Some(bbsink_gzip_begin_backup),
    begin_archive: Some(bbsink_gzip_begin_archive),
    archive_contents: Some(bbsink_gzip_archive_contents),
    end_archive: Some(bbsink_gzip_end_archive),
    begin_manifest: Some(bbsink_forward_begin_manifest),
    manifest_contents: Some(bbsink_gzip_manifest_contents),
    end_manifest: Some(bbsink_forward_end_manifest),
    end_backup: Some(bbsink_forward_end_backup),
    cleanup: Some(bbsink_gzip_cleanup),
};

/*
 * Create a new basebackup sink that performs gzip compression.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(HAVE_LIBZ), allow(unused_variables))]
pub unsafe extern "C" fn bbsink_gzip_new(
    next: *mut bbsink,
    compress: *mut pg_compress_specification,
) -> *mut bbsink {
    #[cfg(not(HAVE_LIBZ))]
    {
        pg_func!(bbsink_gzip_new);
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("gzip compression is not supported by this build")
        );
        /* return NULL; keep compiler quiet */
    }
    #[cfg(HAVE_LIBZ)]
    {
        let sink: *mut bbsink_gzip;
        let compresslevel: c_int;

        Assert!(!next.is_null());

        compresslevel = (*compress).level;
        Assert!(
            (compresslevel >= 1 && compresslevel <= 9) || compresslevel == Z_DEFAULT_COMPRESSION
        );

        sink = palloc0_object::<bbsink_gzip>();
        /* *((const bbsink_ops **) &sink->base.bbs_ops) = &bbsink_gzip_ops; */
        (*sink).base.bbs_ops = &raw const bbsink_gzip_ops;
        (*sink).base.bbs_next = next;
        (*sink).compresslevel = compresslevel;

        &raw mut (*sink).base
    }
}

/*
 * Begin backup.
 */
#[cfg(HAVE_LIBZ)]
unsafe extern "C" fn bbsink_gzip_begin_backup(sink: *mut bbsink) {
    /*
     * We need our own buffer, because we're going to pass different data to
     * the next sink than what gets passed to us.
     */
    (*sink).bbs_buffer = palloc((*sink).bbs_buffer_length) as *mut c_char;

    /*
     * Since deflate() doesn't require the output buffer to be of any
     * particular size, we can just make it the same size as the input buffer.
     */
    /* the size_t bbs_buffer_length passed as the int parameter */
    bbsink_begin_backup(
        (*sink).bbs_next,
        (*sink).bbs_state,
        (*sink).bbs_buffer_length as c_int,
    );
}

/*
 * Prepare to compress the next archive.
 */
#[cfg(HAVE_LIBZ)]
unsafe extern "C" fn bbsink_gzip_begin_archive(sink: *mut bbsink, archive_name: *const c_char) {
    pg_func!(bbsink_gzip_begin_archive);
    let mysink: *mut bbsink_gzip = sink as *mut bbsink_gzip;
    let gz_archive_name: *mut c_char;
    let zs: *mut z_stream = &raw mut (*mysink).zstream;

    /* Initialize compressor object. */
    memset(zs as *mut c_void, 0, size_of::<z_stream>());
    (*zs).zalloc = Some(gzip_palloc);
    (*zs).zfree = Some(gzip_pfree);
    (*zs).next_out = (*(*sink).bbs_next).bbs_buffer as *mut uint8;
    /* size_t to uInt */
    (*zs).avail_out = (*(*sink).bbs_next).bbs_buffer_length as uInt;

    /*
     * We need to use deflateInit2() rather than deflateInit() here so that we
     * can request a gzip header rather than a zlib header. Otherwise, we want
     * to supply the same values that would have been used by default if we
     * had just called deflateInit().
     *
     * Per the documentation for deflateInit2, the third argument must be
     * Z_DEFLATED; the fourth argument is the number of "window bits", by
     * default 15, but adding 16 gets you a gzip header rather than a zlib
     * header; the fifth argument controls memory usage, and 8 is the default;
     * and likewise Z_DEFAULT_STRATEGY is the default for the sixth argument.
     */
    if deflateInit2(
        zs,
        (*mysink).compresslevel,
        Z_DEFLATED,
        15 + 16,
        8,
        Z_DEFAULT_STRATEGY,
    ) != Z_OK
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg!("could not initialize compression library")
        );
    }
    (*mysink).zstream_initialized = true;

    /*
     * Add ".gz" to the archive name. Note that the pg_basebackup -z produces
     * archives named ".tar.gz" rather than ".tgz", so we match that here.
     */
    gz_archive_name = psprintf!("%s.gz", archive_name);
    Assert!(!(*sink).bbs_next.is_null());
    bbsink_begin_archive((*sink).bbs_next, gz_archive_name);
    pfree(gz_archive_name as *mut c_void);
}

/*
 * Compress the input data to the output buffer until we run out of input
 * data. Each time the output buffer fills up, invoke the archive_contents()
 * method for then next sink.
 *
 * Note that since we're compressing the input, it may very commonly happen
 * that we consume all the input data without filling the output buffer. In
 * that case, the compressed representation of the current input data won't
 * actually be sent to the next bbsink until a later call to this function,
 * or perhaps even not until bbsink_gzip_end_archive() is invoked.
 */
#[cfg(HAVE_LIBZ)]
unsafe extern "C" fn bbsink_gzip_archive_contents(sink: *mut bbsink, len: usize) {
    pg_func!(bbsink_gzip_archive_contents);
    let mysink: *mut bbsink_gzip = sink as *mut bbsink_gzip;
    let zs: *mut z_stream = &raw mut (*mysink).zstream;

    /* Compress data from input buffer. */
    (*zs).next_in = (*mysink).base.bbs_buffer as *mut uint8;
    /* size_t to uInt */
    (*zs).avail_in = len as uInt;

    while (*zs).avail_in > 0 {
        let res: c_int;

        /* Write output data into unused portion of output buffer. */
        Assert!((*mysink).bytes_written < (*(*mysink).base.bbs_next).bbs_buffer_length);
        (*zs).next_out = (*(*mysink).base.bbs_next)
            .bbs_buffer
            .add((*mysink).bytes_written) as *mut uint8;
        /* size_t - size_t, stored in the uInt */
        (*zs).avail_out = (*(*mysink).base.bbs_next)
            .bbs_buffer_length
            .wrapping_sub((*mysink).bytes_written) as uInt;

        /*
         * Try to compress. Note that this will update zs->next_in and
         * zs->avail_in according to how much input data was consumed, and
         * zs->next_out and zs->avail_out according to how many output bytes
         * were produced.
         *
         * According to the zlib documentation, Z_STREAM_ERROR should only
         * occur if we've made a programming error, or if say there's been a
         * memory clobber; we use elog() rather than Assert() here out of an
         * abundance of caution.
         */
        res = deflate(zs, Z_NO_FLUSH);
        if res == Z_STREAM_ERROR {
            elog!(ERROR, "could not compress data: %s", (*zs).msg);
        }

        /* Update our notion of how many bytes we've written. */
        /* size_t - uInt, computed in size_t */
        (*mysink).bytes_written = (*(*mysink).base.bbs_next)
            .bbs_buffer_length
            .wrapping_sub((*zs).avail_out as usize);

        /*
         * If the output buffer is full, it's time for the next sink to
         * process the contents.
         */
        if (*mysink).bytes_written >= (*(*mysink).base.bbs_next).bbs_buffer_length {
            bbsink_archive_contents((*sink).bbs_next, (*mysink).bytes_written);
            (*mysink).bytes_written = 0;
        }
    }
}

/*
 * There might be some data inside zlib's internal buffers; we need to get
 * that flushed out and forwarded to the successor sink as archive content.
 *
 * Then we can end processing for this archive.
 */
#[cfg(HAVE_LIBZ)]
unsafe extern "C" fn bbsink_gzip_end_archive(sink: *mut bbsink) {
    pg_func!(bbsink_gzip_end_archive);
    let mysink: *mut bbsink_gzip = sink as *mut bbsink_gzip;
    let zs: *mut z_stream = &raw mut (*mysink).zstream;

    /* There is no more data available. */
    (*zs).next_in = (*mysink).base.bbs_buffer as *mut uint8;
    (*zs).avail_in = 0;

    loop {
        let res: c_int;

        /* Write output data into unused portion of output buffer. */
        Assert!((*mysink).bytes_written < (*(*mysink).base.bbs_next).bbs_buffer_length);
        (*zs).next_out = (*(*mysink).base.bbs_next)
            .bbs_buffer
            .add((*mysink).bytes_written) as *mut uint8;
        /* size_t - size_t, stored in the uInt */
        (*zs).avail_out = (*(*mysink).base.bbs_next)
            .bbs_buffer_length
            .wrapping_sub((*mysink).bytes_written) as uInt;

        /*
         * As bbsink_gzip_archive_contents, but pass Z_FINISH since there is
         * no more input.
         */
        res = deflate(zs, Z_FINISH);
        if res == Z_STREAM_ERROR {
            elog!(ERROR, "could not compress data: %s", (*zs).msg);
        }

        /* Update our notion of how many bytes we've written. */
        /* size_t - uInt, computed in size_t */
        (*mysink).bytes_written = (*(*mysink).base.bbs_next)
            .bbs_buffer_length
            .wrapping_sub((*zs).avail_out as usize);

        /*
         * Apparently we had no data in the output buffer and deflate() was
         * not able to add any. We must be done.
         */
        if (*mysink).bytes_written == 0 {
            break;
        }

        /* Send whatever accumulated output bytes we have. */
        bbsink_archive_contents((*sink).bbs_next, (*mysink).bytes_written);
        (*mysink).bytes_written = 0;
    }

    /* Release the compression resources. */
    deflateEnd(zs);
    (*mysink).zstream_initialized = false;

    /* Must also pass on the information that this archive has ended. */
    bbsink_forward_end_archive(sink);
}

/*
 * Manifest contents are not compressed, but we do need to copy them into
 * the successor sink's buffer, because we have our own.
 */
#[cfg(HAVE_LIBZ)]
unsafe extern "C" fn bbsink_gzip_manifest_contents(sink: *mut bbsink, len: usize) {
    memcpy(
        (*(*sink).bbs_next).bbs_buffer as *mut c_void,
        (*sink).bbs_buffer as *const c_void,
        len,
    );
    bbsink_manifest_contents((*sink).bbs_next, len);
}

/*
 * Wrapper function to adjust the signature of palloc to match what libz
 * expects.
 */
#[cfg(HAVE_LIBZ)]
#[allow(unused_variables)]
unsafe extern "C" fn gzip_palloc(opaque: *mut c_void, items: c_uint, size: c_uint) -> *mut c_void {
    /* unsigned * unsigned, wrapping in unsigned; converted to Size */
    palloc(items.wrapping_mul(size) as Size)
}

/*
 * Wrapper function to adjust the signature of pfree to match what libz
 * expects.
 */
#[cfg(HAVE_LIBZ)]
#[allow(unused_variables)]
unsafe extern "C" fn gzip_pfree(opaque: *mut c_void, address: *mut c_void) {
    pfree(address);
}

/*
 * In case the backup fails, make sure we free the compression context by
 * calling deflateEnd() if needed to avoid a resource leak.
 */
#[cfg(HAVE_LIBZ)]
unsafe extern "C" fn bbsink_gzip_cleanup(sink: *mut bbsink) {
    let mysink: *mut bbsink_gzip = sink as *mut bbsink_gzip;

    if (*mysink).zstream_initialized {
        deflateEnd(&raw mut (*mysink).zstream);
        (*mysink).zstream_initialized = false;
    }
}
