/*-------------------------------------------------------------------------
 *
 * basebackup_zstd.rs
 *	  Basebackup sink implementing zstd compression.
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/backup/basebackup_zstd.rs
 *
 * Ported from basebackup_zstd.c.
 *
 * The C's #ifdef USE_ZSTD is cfg(USE_ZSTD) (a configuration cfg of pg_sys,
 * passed on by this crate's build script), which also gives the <zstd.h>
 * declarations in pg_sys.
 *
 *-------------------------------------------------------------------------
 */

#[allow(unused_imports)]
use core::ffi::*;
#[cfg(USE_ZSTD)]
use core::mem::{align_of, offset_of, size_of};
#[cfg(USE_ZSTD)]
use core::ptr::{null, null_mut};

#[cfg(USE_ZSTD)]
use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(bbsink_zstd_new(_, _));

#[cfg(USE_ZSTD)]
#[repr(C)]
struct bbsink_zstd {
    /* Common information for all types of sink. */
    base: bbsink,

    /* Compression options */
    compress: *mut pg_compress_specification,

    cctx: *mut ZSTD_CCtx,
    zstd_outBuf: ZSTD_outBuffer,
}

/* The layout of the C's struct (sizeof/offsetof of the C, arm64 macOS). */
#[cfg(USE_ZSTD)]
const _: () = assert!(align_of::<bbsink_zstd>() == 8);
#[cfg(USE_ZSTD)]
const _: () = assert!(offset_of!(bbsink_zstd, base) == 0);
#[cfg(USE_ZSTD)]
const _: () = assert!(offset_of!(bbsink_zstd, compress) == 40);
#[cfg(USE_ZSTD)]
const _: () = assert!(offset_of!(bbsink_zstd, cctx) == 48);
#[cfg(USE_ZSTD)]
const _: () = assert!(offset_of!(bbsink_zstd, zstd_outBuf) == 56);
#[cfg(USE_ZSTD)]
const _: () = assert!(size_of::<bbsink_zstd>() == 80);

/*
 * The bbsink_zstd_* callbacks are static in the C, but are called through
 * the function pointers of the table below, so they have the C ABI.
 */
#[cfg(USE_ZSTD)]
static bbsink_zstd_ops: bbsink_ops = bbsink_ops {
    begin_backup: Some(bbsink_zstd_begin_backup),
    begin_archive: Some(bbsink_zstd_begin_archive),
    archive_contents: Some(bbsink_zstd_archive_contents),
    end_archive: Some(bbsink_zstd_end_archive),
    begin_manifest: Some(bbsink_forward_begin_manifest),
    manifest_contents: Some(bbsink_zstd_manifest_contents),
    end_manifest: Some(bbsink_forward_end_manifest),
    end_backup: Some(bbsink_zstd_end_backup),
    cleanup: Some(bbsink_zstd_cleanup),
};

/*
 * Create a new basebackup sink that performs zstd compression.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_ZSTD), allow(unused_variables))]
pub unsafe extern "C" fn bbsink_zstd_new(
    next: *mut bbsink,
    compress: *mut pg_compress_specification,
) -> *mut bbsink {
    #[cfg(not(USE_ZSTD))]
    {
        pg_func!(bbsink_zstd_new);
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("zstd compression is not supported by this build")
        );
        /* return NULL; keep compiler quiet */
    }
    #[cfg(USE_ZSTD)]
    {
        let sink: *mut bbsink_zstd;

        Assert!(!next.is_null());

        sink = palloc0_object::<bbsink_zstd>();
        /* *((const bbsink_ops **) &sink->base.bbs_ops) = &bbsink_zstd_ops; */
        (*sink).base.bbs_ops = &raw const bbsink_zstd_ops;
        (*sink).base.bbs_next = next;
        (*sink).compress = compress;

        &raw mut (*sink).base
    }
}

/*
 * Begin backup.
 */
#[cfg(USE_ZSTD)]
unsafe extern "C" fn bbsink_zstd_begin_backup(sink: *mut bbsink) {
    pg_func!(bbsink_zstd_begin_backup);
    let mysink: *mut bbsink_zstd = sink as *mut bbsink_zstd;
    let mut output_buffer_bound: usize;
    let mut ret: usize;
    let compress: *mut pg_compress_specification = (*mysink).compress;

    (*mysink).cctx = ZSTD_createCCtx();
    if (*mysink).cctx.is_null() {
        elog!(ERROR, "could not create zstd compression context");
    }

    ret = ZSTD_CCtx_setParameter((*mysink).cctx, ZSTD_c_compressionLevel, (*compress).level);
    if ZSTD_isError(ret) != 0 {
        elog!(
            ERROR,
            "could not set zstd compression level to %d: %s",
            (*compress).level,
            ZSTD_getErrorName(ret)
        );
    }

    /* unsigned & int: the int constant is converted to unsigned */
    if ((*compress).options & PG_COMPRESSION_OPTION_WORKERS as c_uint) != 0 {
        /*
         * On older versions of libzstd, this option does not exist, and
         * trying to set it will fail. Similarly for newer versions if they
         * are compiled without threading support.
         */
        ret = ZSTD_CCtx_setParameter((*mysink).cctx, ZSTD_c_nbWorkers, (*compress).workers);
        if ZSTD_isError(ret) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not set compression worker count to %d: %s",
                    (*compress).workers,
                    ZSTD_getErrorName(ret)
                )
            );
        }
    }

    if ((*compress).options & PG_COMPRESSION_OPTION_LONG_DISTANCE as c_uint) != 0 {
        /* the bool converted to the int parameter */
        ret = ZSTD_CCtx_setParameter(
            (*mysink).cctx,
            ZSTD_c_enableLongDistanceMatching,
            (*compress).long_distance as c_int,
        );
        if ZSTD_isError(ret) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not enable long-distance mode: %s",
                    ZSTD_getErrorName(ret)
                )
            );
        }
    }

    /*
     * We need our own buffer, because we're going to pass different data to
     * the next sink than what gets passed to us.
     */
    (*mysink).base.bbs_buffer = palloc((*mysink).base.bbs_buffer_length) as *mut c_char;

    /*
     * Make sure that the next sink's bbs_buffer is big enough to accommodate
     * the compressed input buffer.
     */
    output_buffer_bound = ZSTD_compressBound((*mysink).base.bbs_buffer_length);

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
#[cfg(USE_ZSTD)]
unsafe extern "C" fn bbsink_zstd_begin_archive(sink: *mut bbsink, archive_name: *const c_char) {
    let mysink: *mut bbsink_zstd = sink as *mut bbsink_zstd;
    let zstd_archive_name: *mut c_char;

    /*
     * At the start of each archive we reset the state to start a new
     * compression operation. The parameters are sticky and they will stick
     * around as we are resetting with option ZSTD_reset_session_only.
     */
    ZSTD_CCtx_reset((*mysink).cctx, ZSTD_reset_session_only);

    (*mysink).zstd_outBuf.dst = (*(*mysink).base.bbs_next).bbs_buffer as *mut c_void;
    (*mysink).zstd_outBuf.size = (*(*mysink).base.bbs_next).bbs_buffer_length;
    (*mysink).zstd_outBuf.pos = 0;

    /* Add ".zst" to the archive name. */
    zstd_archive_name = psprintf!("%s.zst", archive_name);
    Assert!(!(*sink).bbs_next.is_null());
    bbsink_begin_archive((*sink).bbs_next, zstd_archive_name);
    pfree(zstd_archive_name as *mut c_void);
}

/*
 * Compress the input data to the output buffer until we run out of input
 * data. Each time the output buffer falls below the compression bound for
 * the input buffer, invoke the archive_contents() method for the next sink.
 *
 * Note that since we're compressing the input, it may very commonly happen
 * that we consume all the input data without filling the output buffer. In
 * that case, the compressed representation of the current input data won't
 * actually be sent to the next bbsink until a later call to this function,
 * or perhaps even not until bbsink_zstd_end_archive() is invoked.
 */
#[cfg(USE_ZSTD)]
unsafe extern "C" fn bbsink_zstd_archive_contents(sink: *mut bbsink, len: usize) {
    pg_func!(bbsink_zstd_archive_contents);
    let mysink: *mut bbsink_zstd = sink as *mut bbsink_zstd;
    let mut inBuf: ZSTD_inBuffer = ZSTD_inBuffer {
        src: (*mysink).base.bbs_buffer as *const c_void,
        size: len,
        pos: 0,
    };

    while inBuf.pos < inBuf.size {
        let yet_to_flush: usize;
        let max_needed: usize = ZSTD_compressBound(inBuf.size.wrapping_sub(inBuf.pos));

        /*
         * If the out buffer is not left with enough space, send the output
         * buffer to the next sink, and reset it.
         */
        if (*mysink)
            .zstd_outBuf
            .size
            .wrapping_sub((*mysink).zstd_outBuf.pos)
            < max_needed
        {
            bbsink_archive_contents((*mysink).base.bbs_next, (*mysink).zstd_outBuf.pos);
            (*mysink).zstd_outBuf.dst = (*(*mysink).base.bbs_next).bbs_buffer as *mut c_void;
            (*mysink).zstd_outBuf.size = (*(*mysink).base.bbs_next).bbs_buffer_length;
            (*mysink).zstd_outBuf.pos = 0;
        }

        yet_to_flush = ZSTD_compressStream2(
            (*mysink).cctx,
            &raw mut (*mysink).zstd_outBuf,
            &raw mut inBuf,
            ZSTD_e_continue,
        );

        if ZSTD_isError(yet_to_flush) != 0 {
            elog!(
                ERROR,
                "could not compress data: %s",
                ZSTD_getErrorName(yet_to_flush)
            );
        }
    }
}

/*
 * There might be some data inside zstd's internal buffers; we need to get that
 * flushed out, also end the zstd frame and then get that forwarded to the
 * successor sink as archive content.
 *
 * Then we can end processing for this archive.
 */
#[cfg(USE_ZSTD)]
unsafe extern "C" fn bbsink_zstd_end_archive(sink: *mut bbsink) {
    pg_func!(bbsink_zstd_end_archive);
    let mysink: *mut bbsink_zstd = sink as *mut bbsink_zstd;
    let mut yet_to_flush: usize;

    /* do { ... } while (yet_to_flush > 0); */
    loop {
        let mut in_: ZSTD_inBuffer = ZSTD_inBuffer {
            src: null(),
            size: 0,
            pos: 0,
        };
        let max_needed: usize = ZSTD_compressBound(0);

        /*
         * If the out buffer is not left with enough space, send the output
         * buffer to the next sink, and reset it.
         */
        if (*mysink)
            .zstd_outBuf
            .size
            .wrapping_sub((*mysink).zstd_outBuf.pos)
            < max_needed
        {
            bbsink_archive_contents((*mysink).base.bbs_next, (*mysink).zstd_outBuf.pos);
            (*mysink).zstd_outBuf.dst = (*(*mysink).base.bbs_next).bbs_buffer as *mut c_void;
            (*mysink).zstd_outBuf.size = (*(*mysink).base.bbs_next).bbs_buffer_length;
            (*mysink).zstd_outBuf.pos = 0;
        }

        yet_to_flush = ZSTD_compressStream2(
            (*mysink).cctx,
            &raw mut (*mysink).zstd_outBuf,
            &raw mut in_,
            ZSTD_e_end,
        );

        if ZSTD_isError(yet_to_flush) != 0 {
            elog!(
                ERROR,
                "could not compress data: %s",
                ZSTD_getErrorName(yet_to_flush)
            );
        }

        if yet_to_flush == 0 {
            break;
        }
    }

    /* Make sure to pass any remaining bytes to the next sink. */
    if (*mysink).zstd_outBuf.pos > 0 {
        bbsink_archive_contents((*mysink).base.bbs_next, (*mysink).zstd_outBuf.pos);
    }

    /* Pass on the information that this archive has ended. */
    bbsink_forward_end_archive(sink);
}

/*
 * Free the resources and context.
 */
#[cfg(USE_ZSTD)]
unsafe extern "C" fn bbsink_zstd_end_backup(
    sink: *mut bbsink,
    endptr: XLogRecPtr,
    endtli: TimeLineID,
) {
    let mysink: *mut bbsink_zstd = sink as *mut bbsink_zstd;

    /* Release the context. */
    if !(*mysink).cctx.is_null() {
        ZSTD_freeCCtx((*mysink).cctx);
        (*mysink).cctx = null_mut();
    }

    bbsink_forward_end_backup(sink, endptr, endtli);
}

/*
 * Manifest contents are not compressed, but we do need to copy them into
 * the successor sink's buffer, because we have our own.
 */
#[cfg(USE_ZSTD)]
unsafe extern "C" fn bbsink_zstd_manifest_contents(sink: *mut bbsink, len: usize) {
    memcpy(
        (*(*sink).bbs_next).bbs_buffer as *mut c_void,
        (*sink).bbs_buffer as *const c_void,
        len,
    );
    bbsink_manifest_contents((*sink).bbs_next, len);
}

/*
 * In case the backup fails, make sure we free any compression context that
 * got allocated, so that we don't leak memory.
 */
#[cfg(USE_ZSTD)]
unsafe extern "C" fn bbsink_zstd_cleanup(sink: *mut bbsink) {
    let mysink: *mut bbsink_zstd = sink as *mut bbsink_zstd;

    /* Release the context if not already released. */
    if !(*mysink).cctx.is_null() {
        ZSTD_freeCCtx((*mysink).cctx);
        (*mysink).cctx = null_mut();
    }
}
