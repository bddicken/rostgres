/*-------------------------------------------------------------------------
 *
 * basebackup_lz4.rs
 *	  Basebackup sink implementing lz4 compression.
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/backup/basebackup_lz4.rs
 *
 * Ported from basebackup_lz4.c.
 *
 * The C's #ifdef USE_LZ4 is cfg(USE_LZ4) (a configuration cfg of pg_sys,
 * passed on by this crate's build script), which also gives the
 * <lz4frame.h> declarations in pg_sys.
 *
 *-------------------------------------------------------------------------
 */

#[allow(unused_imports)]
use core::ffi::*;
#[cfg(USE_LZ4)]
use core::mem::{align_of, offset_of, size_of};
#[cfg(USE_LZ4)]
use core::ptr::{null, null_mut};

#[cfg(USE_LZ4)]
use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(bbsink_lz4_new(_, _));

#[cfg(USE_LZ4)]
#[repr(C)]
struct bbsink_lz4 {
    /* Common information for all types of sink. */
    base: bbsink,

    /* Compression level. */
    compresslevel: c_int,

    ctx: LZ4F_compressionContext_t,
    prefs: LZ4F_preferences_t,

    /* Number of bytes staged in output buffer. */
    bytes_written: usize,
}

/*
 * The layout of the C's struct (sizeof/offsetof of the C, arm64 macOS,
 * lz4 1.11.1: an LZ4F_preferences_t of 56 bytes).
 */
#[cfg(USE_LZ4)]
const _: () = assert!(align_of::<bbsink_lz4>() == 8);
#[cfg(USE_LZ4)]
const _: () = assert!(offset_of!(bbsink_lz4, base) == 0);
#[cfg(USE_LZ4)]
const _: () = assert!(offset_of!(bbsink_lz4, compresslevel) == 40);
#[cfg(USE_LZ4)]
const _: () = assert!(offset_of!(bbsink_lz4, ctx) == 48);
#[cfg(USE_LZ4)]
const _: () = assert!(offset_of!(bbsink_lz4, prefs) == 56);
#[cfg(USE_LZ4)]
const _: () =
    assert!(offset_of!(bbsink_lz4, bytes_written) == 56 + size_of::<LZ4F_preferences_t>());
#[cfg(USE_LZ4)]
const _: () = assert!(size_of::<bbsink_lz4>() == 64 + size_of::<LZ4F_preferences_t>());

/*
 * The bbsink_lz4_* callbacks are static in the C, but are called through
 * the function pointers of the table below, so they have the C ABI.
 */
#[cfg(USE_LZ4)]
static bbsink_lz4_ops: bbsink_ops = bbsink_ops {
    begin_backup: Some(bbsink_lz4_begin_backup),
    begin_archive: Some(bbsink_lz4_begin_archive),
    archive_contents: Some(bbsink_lz4_archive_contents),
    end_archive: Some(bbsink_lz4_end_archive),
    begin_manifest: Some(bbsink_forward_begin_manifest),
    manifest_contents: Some(bbsink_lz4_manifest_contents),
    end_manifest: Some(bbsink_forward_end_manifest),
    end_backup: Some(bbsink_forward_end_backup),
    cleanup: Some(bbsink_lz4_cleanup),
};

/*
 * Create a new basebackup sink that performs lz4 compression.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LZ4), allow(unused_variables))]
pub unsafe extern "C" fn bbsink_lz4_new(
    next: *mut bbsink,
    compress: *mut pg_compress_specification,
) -> *mut bbsink {
    #[cfg(not(USE_LZ4))]
    {
        pg_func!(bbsink_lz4_new);
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("lz4 compression is not supported by this build")
        );
        /* return NULL; keep compiler quiet */
    }
    #[cfg(USE_LZ4)]
    {
        let sink: *mut bbsink_lz4;
        let compresslevel: c_int;

        Assert!(!next.is_null());

        compresslevel = (*compress).level;
        Assert!(compresslevel >= 0 && compresslevel <= 12);

        sink = palloc0_object::<bbsink_lz4>();
        /* *((const bbsink_ops **) &sink->base.bbs_ops) = &bbsink_lz4_ops; */
        (*sink).base.bbs_ops = &raw const bbsink_lz4_ops;
        (*sink).base.bbs_next = next;
        (*sink).compresslevel = compresslevel;

        &raw mut (*sink).base
    }
}

/*
 * Begin backup.
 */
#[cfg(USE_LZ4)]
unsafe extern "C" fn bbsink_lz4_begin_backup(sink: *mut bbsink) {
    let mysink: *mut bbsink_lz4 = sink as *mut bbsink_lz4;
    let mut output_buffer_bound: usize;
    let prefs: *mut LZ4F_preferences_t = &raw mut (*mysink).prefs;

    /* Initialize compressor object. */
    memset(prefs as *mut c_void, 0, size_of::<LZ4F_preferences_t>());
    (*prefs).frameInfo.blockSizeID = LZ4F_max256KB;
    (*prefs).compressionLevel = (*mysink).compresslevel;

    /*
     * We need our own buffer, because we're going to pass different data to
     * the next sink than what gets passed to us.
     */
    (*mysink).base.bbs_buffer = palloc((*mysink).base.bbs_buffer_length) as *mut c_char;

    /*
     * Since LZ4F_compressUpdate() requires the output buffer of size equal or
     * greater than that of LZ4F_compressBound(), make sure we have the next
     * sink's bbs_buffer of length that can accommodate the compressed input
     * buffer.
     */
    output_buffer_bound =
        LZ4F_compressBound((*mysink).base.bbs_buffer_length, &raw const (*mysink).prefs);

    /*
     * The buffer length is expected to be a multiple of BLCKSZ, so round up.
     */
    /* size_t arithmetic: the int BLCKSZ is converted to size_t */
    output_buffer_bound = output_buffer_bound
        .wrapping_add(BLCKSZ as usize)
        .wrapping_sub(output_buffer_bound % BLCKSZ as usize);

    /* the size_t passed as the int parameter */
    bbsink_begin_backup(
        (*sink).bbs_next,
        (*sink).bbs_state,
        output_buffer_bound as c_int,
    );
}

/*
 * Prepare to compress the next archive.
 */
#[cfg(USE_LZ4)]
unsafe extern "C" fn bbsink_lz4_begin_archive(sink: *mut bbsink, archive_name: *const c_char) {
    pg_func!(bbsink_lz4_begin_archive);
    let mysink: *mut bbsink_lz4 = sink as *mut bbsink_lz4;
    let lz4_archive_name: *mut c_char;
    let ctxError: LZ4F_errorCode_t;
    let headerSize: usize;

    /* the int LZ4F_VERSION converted to the unsigned parameter */
    ctxError = LZ4F_createCompressionContext(&raw mut (*mysink).ctx, LZ4F_VERSION as c_uint);
    if LZ4F_isError(ctxError) != 0 {
        elog!(
            ERROR,
            "could not create lz4 compression context: %s",
            LZ4F_getErrorName(ctxError)
        );
    }

    /* First of all write the frame header to destination buffer. */
    headerSize = LZ4F_compressBegin(
        (*mysink).ctx,
        (*(*mysink).base.bbs_next).bbs_buffer as *mut c_void,
        (*(*mysink).base.bbs_next).bbs_buffer_length,
        &raw const (*mysink).prefs,
    );

    if LZ4F_isError(headerSize) != 0 {
        elog!(
            ERROR,
            "could not write lz4 header: %s",
            LZ4F_getErrorName(headerSize)
        );
    }

    /*
     * We need to write the compressed data after the header in the output
     * buffer. So, make sure to update the notion of bytes written to output
     * buffer.
     */
    (*mysink).bytes_written = (*mysink).bytes_written.wrapping_add(headerSize);

    /* Add ".lz4" to the archive name. */
    lz4_archive_name = psprintf!("%s.lz4", archive_name);
    Assert!(!(*sink).bbs_next.is_null());
    bbsink_begin_archive((*sink).bbs_next, lz4_archive_name);
    pfree(lz4_archive_name as *mut c_void);
}

/*
 * Compress the input data to the output buffer until we run out of input
 * data. Each time the output buffer falls below the compression bound for
 * the input buffer, invoke the archive_contents() method for then next sink.
 *
 * Note that since we're compressing the input, it may very commonly happen
 * that we consume all the input data without filling the output buffer. In
 * that case, the compressed representation of the current input data won't
 * actually be sent to the next bbsink until a later call to this function,
 * or perhaps even not until bbsink_lz4_end_archive() is invoked.
 */
#[cfg(USE_LZ4)]
unsafe extern "C" fn bbsink_lz4_archive_contents(sink: *mut bbsink, avail_in: usize) {
    pg_func!(bbsink_lz4_archive_contents);
    let mysink: *mut bbsink_lz4 = sink as *mut bbsink_lz4;
    let compressedSize: usize;
    let avail_in_bound: usize;

    avail_in_bound = LZ4F_compressBound(avail_in, &raw const (*mysink).prefs);

    /*
     * If the number of available bytes has fallen below the value computed by
     * LZ4F_compressBound(), ask the next sink to process the data so that we
     * can empty the buffer.
     */
    if (*(*mysink).base.bbs_next)
        .bbs_buffer_length
        .wrapping_sub((*mysink).bytes_written)
        < avail_in_bound
    {
        bbsink_archive_contents((*sink).bbs_next, (*mysink).bytes_written);
        (*mysink).bytes_written = 0;
    }

    /*
     * Compress the input buffer and write it into the output buffer.
     */
    compressedSize = LZ4F_compressUpdate(
        (*mysink).ctx,
        (*(*mysink).base.bbs_next)
            .bbs_buffer
            .add((*mysink).bytes_written) as *mut c_void,
        (*(*mysink).base.bbs_next)
            .bbs_buffer_length
            .wrapping_sub((*mysink).bytes_written),
        (*mysink).base.bbs_buffer as *mut uint8 as *const c_void,
        avail_in,
        null(),
    );

    if LZ4F_isError(compressedSize) != 0 {
        elog!(
            ERROR,
            "could not compress data: %s",
            LZ4F_getErrorName(compressedSize)
        );
    }

    /*
     * Update our notion of how many bytes we've written into output buffer.
     */
    (*mysink).bytes_written = (*mysink).bytes_written.wrapping_add(compressedSize);
}

/*
 * There might be some data inside lz4's internal buffers; we need to get
 * that flushed out and also finalize the lz4 frame and then get that forwarded
 * to the successor sink as archive content.
 *
 * Then we can end processing for this archive.
 */
#[cfg(USE_LZ4)]
unsafe extern "C" fn bbsink_lz4_end_archive(sink: *mut bbsink) {
    pg_func!(bbsink_lz4_end_archive);
    let mysink: *mut bbsink_lz4 = sink as *mut bbsink_lz4;
    let compressedSize: usize;
    let lz4_footer_bound: usize;

    lz4_footer_bound = LZ4F_compressBound(0, &raw const (*mysink).prefs);

    Assert!((*(*mysink).base.bbs_next).bbs_buffer_length >= lz4_footer_bound);

    if (*(*mysink).base.bbs_next)
        .bbs_buffer_length
        .wrapping_sub((*mysink).bytes_written)
        < lz4_footer_bound
    {
        bbsink_archive_contents((*sink).bbs_next, (*mysink).bytes_written);
        (*mysink).bytes_written = 0;
    }

    compressedSize = LZ4F_compressEnd(
        (*mysink).ctx,
        (*(*mysink).base.bbs_next)
            .bbs_buffer
            .add((*mysink).bytes_written) as *mut c_void,
        (*(*mysink).base.bbs_next)
            .bbs_buffer_length
            .wrapping_sub((*mysink).bytes_written),
        null(),
    );

    if LZ4F_isError(compressedSize) != 0 {
        elog!(
            ERROR,
            "could not end lz4 compression: %s",
            LZ4F_getErrorName(compressedSize)
        );
    }

    /* Update our notion of how many bytes we've written. */
    (*mysink).bytes_written = (*mysink).bytes_written.wrapping_add(compressedSize);

    /* Send whatever accumulated output bytes we have. */
    bbsink_archive_contents((*sink).bbs_next, (*mysink).bytes_written);
    (*mysink).bytes_written = 0;

    /* Release the resources. */
    LZ4F_freeCompressionContext((*mysink).ctx);
    (*mysink).ctx = null_mut();

    /* Pass on the information that this archive has ended. */
    bbsink_forward_end_archive(sink);
}

/*
 * Manifest contents are not compressed, but we do need to copy them into
 * the successor sink's buffer, because we have our own.
 */
#[cfg(USE_LZ4)]
unsafe extern "C" fn bbsink_lz4_manifest_contents(sink: *mut bbsink, len: usize) {
    memcpy(
        (*(*sink).bbs_next).bbs_buffer as *mut c_void,
        (*sink).bbs_buffer as *const c_void,
        len,
    );
    bbsink_manifest_contents((*sink).bbs_next, len);
}

/*
 * In case the backup fails, make sure we free the compression context by
 * calling LZ4F_freeCompressionContext() if needed to avoid memory leak.
 */
#[cfg(USE_LZ4)]
unsafe extern "C" fn bbsink_lz4_cleanup(sink: *mut bbsink) {
    let mysink: *mut bbsink_lz4 = sink as *mut bbsink_lz4;

    if !(*mysink).ctx.is_null() {
        LZ4F_freeCompressionContext((*mysink).ctx);
        (*mysink).ctx = null_mut();
    }
}
