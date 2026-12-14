/*-------------------------------------------------------------------------
 *
 * xloginsert.rs
 *		Functions for constructing WAL records
 *
 * Constructing a WAL record begins with a call to XLogBeginInsert,
 * followed by a number of XLogRegister* calls. The registered data is
 * collected in private working memory, and finally assembled into a chain
 * of XLogRecData structs by a call to XLogRecordAssemble(). See
 * access/transam/README for details.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/access/transam/xloginsert.rs
 *
 * Ported from xloginsert.c.
 *
 * Port notes.
 *
 * The TRACE_POSTGRESQL_WAL_INSERT probe, like every probe in a build
 * without dtrace, expands to "do {} while (0)"; it is kept as a comment, in
 * place.
 *
 * USE_LZ4 and USE_ZSTD are cfgs of the same names (CONFIG_CFGS); both
 * branches of each #ifdef are here.  The #ifdef USE_ASSERT_CHECKING blocks
 * are `if ASSERT_CHECKING`; the one #ifdef WAL_DEBUG block is under the
 * developer-only cfg of that name.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, align_of, offset_of, size_of};
use core::ptr::{null, null_mut};

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(XLogBeginInsert());
pg_check_decl!(XLogEnsureRecordSpace(_, _));
pg_check_decl!(XLogResetInsertion());
pg_check_decl!(XLogRegisterBuffer(_, _, _));
pg_check_decl!(XLogRegisterBlock(_, _, _, _, _, _));
pg_check_decl!(XLogRegisterData(_, _));
pg_check_decl!(XLogRegisterBufData(_, _, _));
pg_check_decl!(XLogSetRecordFlags(_));
pg_check_decl!(XLogInsert(_, _));
pg_check_decl!(XLogSimpleInsertInt64(_, _, _));
pg_check_decl!(XLogGetFakeLSN(_));
pg_check_decl!(XLogCheckBufferNeedsBackup(_));
pg_check_decl!(XLogSaveBufferForHint(_, _));
pg_check_decl!(log_newpage(_, _, _, _, _));
pg_check_decl!(log_newpages(_, _, _, _, _, _));
pg_check_decl!(log_newpage_buffer(_, _));
pg_check_decl!(log_newpage_range(_, _, _, _, _));
pg_check_decl!(InitXLogInsert());

/*
 * Guess the maximum buffer size required to store a compressed version of
 * backup block image.
 */
/* #define LZ4_MAX_BLCKSZ LZ4_COMPRESSBOUND(BLCKSZ): an int (8240) */
#[cfg(USE_LZ4)]
const LZ4_MAX_BLCKSZ: c_int = LZ4_COMPRESSBOUND(BLCKSZ);
/* #define LZ4_MAX_BLCKSZ 0 */
#[cfg(not(USE_LZ4))]
const LZ4_MAX_BLCKSZ: c_int = 0;

/* #define ZSTD_MAX_BLCKSZ ZSTD_COMPRESSBOUND(BLCKSZ): an int (8284) */
#[cfg(USE_ZSTD)]
const ZSTD_MAX_BLCKSZ: c_int = ZSTD_COMPRESSBOUND(BLCKSZ);
/* #define ZSTD_MAX_BLCKSZ 0 */
#[cfg(not(USE_ZSTD))]
const ZSTD_MAX_BLCKSZ: c_int = 0;

/* #define PGLZ_MAX_BLCKSZ PGLZ_MAX_OUTPUT(BLCKSZ): an int (8196) */
const PGLZ_MAX_BLCKSZ: c_int = PGLZ_MAX_OUTPUT(BLCKSZ);

/* Buffer size required to store a compressed version of backup block image */
/*
 * #define COMPRESS_BUFSIZE	Max(Max(PGLZ_MAX_BLCKSZ, LZ4_MAX_BLCKSZ), ZSTD_MAX_BLCKSZ)
 *
 * Max(x, y) is ((x) > (y) ? (x) : (y)), written out since this is a
 * constant expression; three ints give an int.
 */
const COMPRESS_BUFSIZE_INNER: c_int = if PGLZ_MAX_BLCKSZ > LZ4_MAX_BLCKSZ {
    PGLZ_MAX_BLCKSZ
} else {
    LZ4_MAX_BLCKSZ
};
const COMPRESS_BUFSIZE: c_int = if COMPRESS_BUFSIZE_INNER > ZSTD_MAX_BLCKSZ {
    COMPRESS_BUFSIZE_INNER
} else {
    ZSTD_MAX_BLCKSZ
};

/*
 * For each block reference registered with XLogRegisterBuffer, we fill in
 * a registered_buffer struct.
 */
#[repr(C)]
struct registered_buffer {
    in_use: bool,             /* is this slot in use? */
    flags: uint8,             /* REGBUF_* flags */
    rlocator: RelFileLocator, /* identifies the relation and block */
    forkno: ForkNumber,
    block: BlockNumber,
    page: *const PageData, /* page content */
    rdata_len: uint32,     /* total length of data in rdata chain */
    /* head of the chain of data registered with this block */
    rdata_head: *mut XLogRecData,
    /* last entry in the chain, or &rdata_head if empty */
    rdata_tail: *mut XLogRecData,

    /*
     * temporary rdatas used to hold references to backup block data in
     * XLogRecordAssemble()
     */
    bkp_rdatas: [XLogRecData; 2],

    /* buffer to store a compressed version of backup block image */
    compressed_page: [c_char; COMPRESS_BUFSIZE as usize],
}

/*
 * The layout of the C's struct (checked against the C with sizeof/offsetof,
 * built with USE_LZ4 and USE_ZSTD: COMPRESS_BUFSIZE 8284).  The offsets do
 * not depend on COMPRESS_BUFSIZE; the size is the end of compressed_page
 * rounded up to the alignment.
 */
const _: () = assert!(align_of::<registered_buffer>() == 8);
const _: () = assert!(offset_of!(registered_buffer, in_use) == 0);
const _: () = assert!(offset_of!(registered_buffer, flags) == 1);
const _: () = assert!(offset_of!(registered_buffer, rlocator) == 4);
const _: () = assert!(offset_of!(registered_buffer, forkno) == 16);
const _: () = assert!(offset_of!(registered_buffer, block) == 20);
const _: () = assert!(offset_of!(registered_buffer, page) == 24);
const _: () = assert!(offset_of!(registered_buffer, rdata_len) == 32);
const _: () = assert!(offset_of!(registered_buffer, rdata_head) == 40);
const _: () = assert!(offset_of!(registered_buffer, rdata_tail) == 48);
const _: () = assert!(offset_of!(registered_buffer, bkp_rdatas) == 56);
const _: () = assert!(offset_of!(registered_buffer, compressed_page) == 104);
const _: () = assert!(
    size_of::<registered_buffer>() == (104 + COMPRESS_BUFSIZE as usize).next_multiple_of(8)
);
#[cfg(all(USE_LZ4, USE_ZSTD))]
const _: () =
    assert!(BLCKSZ != 8192 || (COMPRESS_BUFSIZE == 8284 && size_of::<registered_buffer>() == 8392));

static mut registered_buffers: *mut registered_buffer = null_mut();
static mut max_registered_buffers: c_int = 0; /* allocated size */
/* highest block_id + 1 currently registered */
static mut max_registered_block_id: c_int = 0;

/*
 * A chain of XLogRecDatas to hold the "main data" of a WAL record, registered
 * with XLogRegisterData(...).
 */
static mut mainrdata_head: *mut XLogRecData = null_mut();
/* (XLogRecData *) &mainrdata_head: 'next' is the struct's first member */
static mut mainrdata_last: *mut XLogRecData = (&raw mut mainrdata_head).cast::<XLogRecData>();
static mut mainrdata_len: uint64 = 0; /* total # of bytes in chain */

/* flags for the in-progress insertion */
static mut curinsert_flags: uint8 = 0;

/*
 * These are used to hold the record header while constructing a record.
 * 'hdr_scratch' is not a plain variable, but is palloc'd at initialization,
 * because we want it to be MAXALIGNed and padding bytes zeroed.
 *
 * For simplicity, it's allocated large enough to hold the headers for any
 * WAL record.
 */
static mut hdr_rdt: XLogRecData = XLogRecData {
    next: null_mut(),
    data: null(),
    len: 0,
};
static mut hdr_scratch: *mut c_char = null_mut();

/* #define SizeOfXlogOrigin	(sizeof(ReplOriginId) + sizeof(char)): a size_t */
const SizeOfXlogOrigin: Size = size_of::<ReplOriginId>() + size_of::<c_char>();
/* #define SizeOfXLogTransactionId	(sizeof(TransactionId) + sizeof(char)): a size_t */
const SizeOfXLogTransactionId: Size = size_of::<TransactionId>() + size_of::<c_char>();

/*
 * #define HEADER_SCRATCH_SIZE \
 *	(SizeOfXLogRecord + \
 *	 MaxSizeOfXLogRecordBlockHeader * (XLR_MAX_BLOCK_ID + 1) + \
 *	 SizeOfXLogRecordDataHeaderLong + SizeOfXlogOrigin + \
 *	 SizeOfXLogTransactionId)
 *
 * A size_t (the int XLR_MAX_BLOCK_ID + 1 is converted): 24 + 27 * 33 + 5 +
 * 3 + 5 = 928.
 */
const HEADER_SCRATCH_SIZE: Size = SizeOfXLogRecord
    + MaxSizeOfXLogRecordBlockHeader * (XLR_MAX_BLOCK_ID + 1) as Size
    + SizeOfXLogRecordDataHeaderLong
    + SizeOfXlogOrigin
    + SizeOfXLogTransactionId;

const _: () = assert!(HEADER_SCRATCH_SIZE == 928);

/*
 * An array of XLogRecData structs, to hold registered data.
 */
static mut rdatas: *mut XLogRecData = null_mut();
static mut num_rdatas: c_int = 0; /* entries currently used */
static mut max_rdatas: c_int = 0; /* allocated size */

static mut begininsert_called: bool = false;

/* Memory context to hold the registered buffer and data references. */
static mut xloginsert_cxt: MemoryContext = null_mut();

/* <stdint.h>'s `#define UINT16_MAX 65535`, an int */
const UINT16_MAX: c_int = 65535;

/*
 * static XLogRecData *XLogRecordAssemble(RmgrId rmid, uint8 info,
 *									   XLogRecPtr RedoRecPtr, bool doPageWrites,
 *									   XLogRecPtr *fpw_lsn, int *num_fpi,
 *									   uint64 *fpi_bytes,
 *									   bool *topxid_included);
 * static bool XLogCompressBackupBlock(const PageData *page, uint16 hole_offset,
 *									uint16 hole_length, void *dest, uint16 *dlen);
 */

/*
 * Begin constructing a WAL record. This must be called before the
 * XLogRegister* functions and XLogInsert().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogBeginInsert() {
    pg_func!(XLogBeginInsert);

    Assert!(max_registered_block_id == 0);
    Assert!(mainrdata_last == (&raw mut mainrdata_head).cast::<XLogRecData>());
    Assert!(mainrdata_len == 0);

    /* cross-check on whether we should be here or not */
    if !XLogInsertAllowed() {
        elog!(ERROR, "cannot make new WAL entries during recovery");
    }

    if begininsert_called {
        elog!(ERROR, "XLogBeginInsert was already called");
    }

    begininsert_called = true;
}

/*
 * Ensure that there are enough buffer and data slots in the working area,
 * for subsequent XLogRegisterBuffer, XLogRegisterData and XLogRegisterBufData
 * calls.
 *
 * There is always space for a small number of buffers and data chunks, enough
 * for most record types. This function is for the exceptional cases that need
 * more.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogEnsureRecordSpace(mut max_block_id: c_int, mut ndatas: c_int) {
    pg_func!(XLogEnsureRecordSpace);

    let nbuffers: c_int;

    /*
     * This must be called before entering a critical section, because
     * allocating memory inside a critical section can fail. repalloc() will
     * check the same, but better to check it here too so that we fail
     * consistently even if the arrays happen to be large enough already.
     */
    Assert!(core::ptr::read_volatile(&raw const CritSectionCount) == 0);

    /* the minimum values can't be decreased */
    if max_block_id < XLR_NORMAL_MAX_BLOCK_ID {
        max_block_id = XLR_NORMAL_MAX_BLOCK_ID;
    }
    if ndatas < XLR_NORMAL_RDATAS {
        ndatas = XLR_NORMAL_RDATAS;
    }

    if max_block_id > XLR_MAX_BLOCK_ID {
        elog!(
            ERROR,
            "maximum number of WAL record block references exceeded"
        );
    }
    /* (max_block_id is between XLR_NORMAL_MAX_BLOCK_ID and XLR_MAX_BLOCK_ID) */
    nbuffers = max_block_id + 1;

    if nbuffers > max_registered_buffers {
        /* (sizeof * int: the int is converted to size_t) */
        registered_buffers = repalloc(
            registered_buffers.cast::<c_void>(),
            size_of::<registered_buffer>().wrapping_mul(nbuffers as Size),
        )
        .cast::<registered_buffer>();

        /*
         * At least the padding bytes in the structs must be zeroed, because
         * they are included in WAL data, but initialize it all for tidiness.
         */
        MemSet(
            registered_buffers.offset(max_registered_buffers as isize),
            0,
            (nbuffers.wrapping_sub(max_registered_buffers) as Size)
                .wrapping_mul(size_of::<registered_buffer>()),
        );
        max_registered_buffers = nbuffers;
    }

    if ndatas > max_rdatas {
        /* (sizeof * int: the int is converted to size_t) */
        rdatas = repalloc(
            rdatas.cast::<c_void>(),
            size_of::<XLogRecData>().wrapping_mul(ndatas as Size),
        )
        .cast::<XLogRecData>();
        max_rdatas = ndatas;
    }
}

/*
 * Reset WAL record construction buffers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogResetInsertion() {
    let mut i: c_int;

    i = 0;
    while i < max_registered_block_id {
        (*registered_buffers.offset(i as isize)).in_use = false;
        i += 1;
    }

    num_rdatas = 0;
    max_registered_block_id = 0;
    mainrdata_len = 0;
    mainrdata_last = (&raw mut mainrdata_head).cast::<XLogRecData>();
    curinsert_flags = 0;
    begininsert_called = false;
}

/*
 * Register a reference to a buffer with the WAL record being constructed.
 * This must be called for every page that the WAL-logged operation modifies.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogRegisterBuffer(block_id: uint8, buffer: Buffer, flags: uint8) {
    pg_func!(XLogRegisterBuffer);

    let regbuf: *mut registered_buffer;

    /* NO_IMAGE doesn't make sense with FORCE_IMAGE */
    Assert!(
        !((flags as c_int & REGBUF_FORCE_IMAGE) != 0 && (flags as c_int & REGBUF_NO_IMAGE) != 0)
    );
    Assert!(begininsert_called);

    /*
     * Ordinarily, the buffer should be exclusive-locked (or share-exclusive
     * in case of hint bits) and marked dirty before we get here, otherwise we
     * could end up violating one of the rules in access/transam/README.
     *
     * Some callers intentionally register a clean page and never update that
     * page's LSN; in that case they can pass the flag REGBUF_NO_CHANGE to
     * bypass these checks.
     */
    if ASSERT_CHECKING {
        if (flags as c_int & REGBUF_NO_CHANGE) == 0 {
            Assert!(BufferIsDirty(buffer));
            Assert!(
                BufferIsLockedByMeInMode(buffer, BUFFER_LOCK_EXCLUSIVE)
                    || BufferIsLockedByMeInMode(buffer, BUFFER_LOCK_SHARE_EXCLUSIVE)
            );
        }
    }

    if block_id as c_int >= max_registered_block_id {
        if block_id as c_int >= max_registered_buffers {
            elog!(ERROR, "too many registered buffers");
        }
        max_registered_block_id = block_id as c_int + 1;
    }

    regbuf = registered_buffers.add(block_id as usize);

    BufferGetTag(
        buffer,
        &raw mut (*regbuf).rlocator,
        &raw mut (*regbuf).forkno,
        &raw mut (*regbuf).block,
    );
    (*regbuf).page = BufferGetPage(buffer);
    (*regbuf).flags = flags;
    (*regbuf).rdata_tail = (&raw mut (*regbuf).rdata_head).cast::<XLogRecData>();
    (*regbuf).rdata_len = 0;

    /*
     * Check that this page hasn't already been registered with some other
     * block_id.
     */
    if ASSERT_CHECKING {
        let mut i: c_int;

        i = 0;
        while i < max_registered_block_id {
            let regbuf_old: *mut registered_buffer = registered_buffers.offset(i as isize);

            if i == block_id as c_int || !(*regbuf_old).in_use {
                i += 1;
                continue;
            }

            Assert!(
                !RelFileLocatorEquals((*regbuf_old).rlocator, (*regbuf).rlocator)
                    || (*regbuf_old).forkno != (*regbuf).forkno
                    || (*regbuf_old).block != (*regbuf).block
            );
            i += 1;
        }
    }

    (*regbuf).in_use = true;
}

/*
 * Like XLogRegisterBuffer, but for registering a block that's not in the
 * shared buffer pool (i.e. when you don't have a Buffer for it).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogRegisterBlock(
    block_id: uint8,
    rlocator: *mut RelFileLocator,
    forknum: ForkNumber,
    blknum: BlockNumber,
    page: *const PageData,
    flags: uint8,
) {
    pg_func!(XLogRegisterBlock);

    let regbuf: *mut registered_buffer;

    Assert!(begininsert_called);

    if block_id as c_int >= max_registered_block_id {
        max_registered_block_id = block_id as c_int + 1;
    }

    if block_id as c_int >= max_registered_buffers {
        elog!(ERROR, "too many registered buffers");
    }

    regbuf = registered_buffers.add(block_id as usize);

    (*regbuf).rlocator = *rlocator;
    (*regbuf).forkno = forknum;
    (*regbuf).block = blknum;
    (*regbuf).page = page;
    (*regbuf).flags = flags;
    (*regbuf).rdata_tail = (&raw mut (*regbuf).rdata_head).cast::<XLogRecData>();
    (*regbuf).rdata_len = 0;

    /*
     * Check that this page hasn't already been registered with some other
     * block_id.
     */
    if ASSERT_CHECKING {
        let mut i: c_int;

        i = 0;
        while i < max_registered_block_id {
            let regbuf_old: *mut registered_buffer = registered_buffers.offset(i as isize);

            if i == block_id as c_int || !(*regbuf_old).in_use {
                i += 1;
                continue;
            }

            Assert!(
                !RelFileLocatorEquals((*regbuf_old).rlocator, (*regbuf).rlocator)
                    || (*regbuf_old).forkno != (*regbuf).forkno
                    || (*regbuf_old).block != (*regbuf).block
            );
            i += 1;
        }
    }

    (*regbuf).in_use = true;
}

/*
 * Add data to the WAL record that's being constructed.
 *
 * The data is appended to the "main chunk", available at replay with
 * XLogRecGetData().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogRegisterData(data: *const c_void, len: uint32) {
    pg_func!(XLogRegisterData);

    let rdata: *mut XLogRecData;

    Assert!(begininsert_called);

    if num_rdatas >= max_rdatas {
        ereport!(
            ERROR,
            errmsg_internal!("too much WAL data"),
            errdetail_internal!(
                "%d out of %d data segments are already in use.",
                num_rdatas,
                max_rdatas
            )
        );
    }
    /* rdatas[num_rdatas++] (num_rdatas < max_rdatas) */
    rdata = rdatas.offset(num_rdatas as isize);
    num_rdatas += 1;

    (*rdata).data = data;
    (*rdata).len = len;

    /*
     * we use the mainrdata_last pointer to track the end of the chain, so no
     * need to clear 'next' here.
     */

    (*mainrdata_last).next = rdata;
    mainrdata_last = rdata;

    mainrdata_len = mainrdata_len.wrapping_add(len as uint64);
}

/*
 * Add buffer-specific data to the WAL record that's being constructed.
 *
 * Block_id must reference a block previously registered with
 * XLogRegisterBuffer(). If this is called more than once for the same
 * block_id, the data is appended.
 *
 * The maximum amount of data that can be registered per block is 65535
 * bytes. That should be plenty; if you need more than BLCKSZ bytes to
 * reconstruct the changes to the page, you might as well just log a full
 * copy of it. (the "main data" that's not associated with a block is not
 * limited)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogRegisterBufData(block_id: uint8, data: *const c_void, len: uint32) {
    pg_func!(XLogRegisterBufData);

    let regbuf: *mut registered_buffer;
    let rdata: *mut XLogRecData;

    Assert!(begininsert_called);

    /* find the registered buffer struct */
    regbuf = registered_buffers.add(block_id as usize);
    if !(*regbuf).in_use {
        elog!(
            ERROR,
            "no block with id %d registered with WAL insertion",
            block_id as c_int
        );
    }

    /*
     * Check against max_rdatas and ensure we do not register more data per
     * buffer than can be handled by the physical data format; i.e. that
     * regbuf->rdata_len does not grow beyond what
     * XLogRecordBlockHeader->data_length can hold.
     */
    if num_rdatas >= max_rdatas {
        ereport!(
            ERROR,
            errmsg_internal!("too much WAL data"),
            errdetail_internal!(
                "%d out of %d data segments are already in use.",
                num_rdatas,
                max_rdatas
            )
        );
    }
    /* (uint32 + uint32 wraps; the int UINT16_MAX is converted to uint32) */
    if (*regbuf).rdata_len.wrapping_add(len) > UINT16_MAX as uint32 || len > UINT16_MAX as uint32 {
        ereport!(
            ERROR,
            errmsg_internal!("too much WAL data"),
            errdetail_internal!(
                "Registering more than maximum %u bytes allowed to block %u: current %u bytes, adding %u bytes.",
                UINT16_MAX as c_uint,
                block_id as c_uint,
                (*regbuf).rdata_len,
                len
            )
        );
    }

    /* rdatas[num_rdatas++] (num_rdatas < max_rdatas) */
    rdata = rdatas.offset(num_rdatas as isize);
    num_rdatas += 1;

    (*rdata).data = data;
    (*rdata).len = len;

    (*(*regbuf).rdata_tail).next = rdata;
    (*regbuf).rdata_tail = rdata;
    (*regbuf).rdata_len = (*regbuf).rdata_len.wrapping_add(len);
}

/*
 * Set insert status flags for the upcoming WAL record.
 *
 * The flags that can be used here are:
 * - XLOG_INCLUDE_ORIGIN, to determine if the replication origin should be
 *	 included in the record.
 * - XLOG_MARK_UNIMPORTANT, to signal that the record is not important for
 *	 durability, which allows to avoid triggering WAL archiving and other
 *	 background activity.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogSetRecordFlags(flags: uint8) {
    Assert!(begininsert_called);
    curinsert_flags |= flags;
}

/*
 * Insert an XLOG record having the specified RMID and info bytes, with the
 * body of the record being the data and buffer references registered earlier
 * with XLogRegister* calls.
 *
 * Returns XLOG pointer to end of record (beginning of next record).
 * This can be used as LSN for data pages affected by the logged action.
 * (LSN is the XLOG point up to which the XLOG must be flushed to disk
 * before the data page can be written out.  This implements the basic
 * WAL rule "write the log before the data".)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogInsert(rmid: RmgrId, info: uint8) -> XLogRecPtr {
    pg_func!(XLogInsert);

    let mut EndPos: XLogRecPtr;

    /* XLogBeginInsert() must have been called. */
    if !begininsert_called {
        elog!(ERROR, "XLogBeginInsert was not called");
    }

    /*
     * The caller can set rmgr bits, XLR_SPECIAL_REL_UPDATE and
     * XLR_CHECK_CONSISTENCY; the rest are reserved for use by me.
     */
    if (info as c_int & !(XLR_RMGR_INFO_MASK | XLR_SPECIAL_REL_UPDATE | XLR_CHECK_CONSISTENCY)) != 0
    {
        /* (the uint8 is promoted to int) */
        elog!(
            PANIC,
            "invalid xlog info mask %02X",
            info as c_int as c_uint
        );
    }

    /* TRACE_POSTGRESQL_WAL_INSERT(rmid, info); */

    /*
     * In bootstrap mode, we don't actually log anything but XLOG resources;
     * return a phony record pointer.
     */
    if IsBootstrapProcessingMode() && rmid as c_int != RM_XLOG_ID as c_int {
        XLogResetInsertion();
        /* (the uintptr_t is converted to XLogRecPtr) */
        EndPos = SizeOfXLogLongPHD as XLogRecPtr; /* start of 1st chkpt record */
        return EndPos;
    }

    loop {
        /* uninitialized in the C; GetFullPageWriteInfo() sets both */
        let mut RedoRecPtr: XLogRecPtr = 0;
        let mut doPageWrites: bool = false;
        let mut topxid_included: bool = false;
        /* uninitialized in the C; XLogRecordAssemble() sets it */
        let mut fpw_lsn: XLogRecPtr = 0;
        let rdt: *mut XLogRecData;
        let mut num_fpi: c_int = 0;
        let mut fpi_bytes: uint64 = 0;

        /*
         * Get values needed to decide whether to do full-page writes. Since
         * we don't yet have an insertion lock, these could change under us,
         * but XLogInsertRecord will recheck them once it has a lock.
         */
        GetFullPageWriteInfo(&raw mut RedoRecPtr, &raw mut doPageWrites);

        rdt = XLogRecordAssemble(
            rmid,
            info,
            RedoRecPtr,
            doPageWrites,
            &raw mut fpw_lsn,
            &raw mut num_fpi,
            &raw mut fpi_bytes,
            &raw mut topxid_included,
        );

        /*
         * PERF: 19.0 calls XLogInsertRecord() here, with the CRC of the
         * record's data already computed by XLogRecordAssemble().  The
         * assembled record leaves its CRC to XLogInsertRecordDeferredCrc()
         * (xlog.rs), which computes it over the very same bytes in the same
         * order, either from the WAL buffer once they are copied there, or
         * from the rdata chain before the copy, and so arrives at the same
         * value.
         */
        EndPos = crate::xlog::XLogInsertRecordDeferredCrc(
            rdt,
            fpw_lsn,
            curinsert_flags,
            num_fpi,
            fpi_bytes,
            topxid_included,
        );
        /* do { ... } while (!XLogRecPtrIsValid(EndPos)); */
        if XLogRecPtrIsValid(EndPos) {
            break;
        }
    }

    XLogResetInsertion();

    EndPos
}

/*
 * Simple wrapper to XLogInsert to insert a WAL record with elementary
 * contents (only an int64 is supported as value currently).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogSimpleInsertInt64(
    rmid: RmgrId,
    info: uint8,
    value: int64,
) -> XLogRecPtr {
    XLogBeginInsert();
    /* (sizeof(value), a size_t, is converted to the uint32 parameter) */
    XLogRegisterData(
        (&raw const value).cast::<c_void>(),
        size_of::<int64>() as uint32,
    );
    XLogInsert(rmid, info)
}

/*
 * XLogGetFakeLSN - get a fake LSN for an index page that isn't WAL-logged.
 *
 * Some index AMs use LSNs to detect concurrent page modifications, but not
 * all index pages are WAL-logged.  This function provides a sequence of fake
 * LSNs for that purpose.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogGetFakeLSN(rel: Relation) -> XLogRecPtr {
    if (*(*rel).rd_rel).relpersistence == RELPERSISTENCE_TEMP as c_char {
        /*
         * Temporary relations are only accessible in our session, so a simple
         * backend-local counter will do.
         */
        static mut counter: XLogRecPtr = FirstNormalUnloggedLSN;

        /* return counter++; */
        let r: XLogRecPtr = counter;
        counter = counter.wrapping_add(1);
        r
    } else if (*(*rel).rd_rel).relpersistence == RELPERSISTENCE_UNLOGGED as c_char {
        /*
         * Unlogged relations are accessible from other backends, and survive
         * (clean) restarts.  GetFakeLSNForUnloggedRel() handles that for us.
         */
        GetFakeLSNForUnloggedRel()
    } else {
        /*
         * WAL-logging on this relation will start after commit, so its LSNs
         * must be distinct numbers smaller than the LSN at the next commit.
         * Emit a dummy WAL record if insert-LSN hasn't advanced after the
         * last call.
         */
        static mut lastlsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
        let mut currlsn: XLogRecPtr = GetXLogInsertEndRecPtr();

        Assert!(!RelationNeedsWAL(rel));
        Assert!(RelationIsPermanent(rel));

        /* No need for an actual record if we already have a distinct LSN */
        if XLogRecPtrIsValid(lastlsn) && lastlsn == currlsn {
            currlsn = XLogAssignLSN();
        }

        lastlsn = currlsn;
        currlsn
    }
}

/*
 * Assemble a WAL record from the registered data and buffers into an
 * XLogRecData chain, ready for insertion with XLogInsertRecord().
 *
 * The record header fields are filled in, except for the xl_prev field. The
 * calculated CRC does not include the record header yet.
 *
 * If there are any registered buffers, and a full-page image was not taken
 * of all of them, *fpw_lsn is set to the lowest LSN among such pages. This
 * signals that the assembled record is only good for insertion on the
 * assumption that the RedoRecPtr and doPageWrites values were up-to-date.
 *
 * *topxid_included is set if the topmost transaction ID is logged with the
 * current subtransaction.
 */
#[allow(clippy::too_many_arguments)]
#[allow(clippy::if_same_then_else)] /* the C's needs_backup tests, two of them false */
unsafe fn XLogRecordAssemble(
    rmid: RmgrId,
    mut info: uint8,
    RedoRecPtr: XLogRecPtr,
    doPageWrites: bool,
    fpw_lsn: *mut XLogRecPtr,
    num_fpi: *mut c_int,
    fpi_bytes: *mut uint64,
    topxid_included: *mut bool,
) -> *mut XLogRecData {
    pg_func!(XLogRecordAssemble);

    /* XLogRecData *rdt; (PERF: unused, see the CRC below) */
    let mut total_len: uint64 = 0;
    let mut block_id: c_int;
    /* uninitialized in the C; INIT_CRC32C() sets it */
    let mut rdata_crc: pg_crc32c = 0;
    let mut prev_regbuf: *mut registered_buffer = null_mut();
    let mut rdt_datas_last: *mut XLogRecData;
    let rechdr: *mut XLogRecord;
    let mut scratch: *mut c_char = hdr_scratch;

    /*
     * Note: this function can be called multiple times for the same record.
     * All the modifications we do to the rdata chains below must handle that.
     */

    /* The record begins with the fixed-size header */
    rechdr = scratch.cast::<XLogRecord>();
    scratch = scratch.add(SizeOfXLogRecord);

    hdr_rdt.next = null_mut();
    rdt_datas_last = &raw mut hdr_rdt;
    hdr_rdt.data = hdr_scratch.cast::<c_void>();

    /*
     * Enforce consistency checks for this record if user is looking for it.
     * Do this before at the beginning of this routine to give the possibility
     * for callers of XLogInsert() to pass XLR_CHECK_CONSISTENCY directly for
     * a record.
     */
    if *wal_consistency_checking.add(rmid as usize) {
        info |= XLR_CHECK_CONSISTENCY as uint8;
    }

    /*
     * Make an rdata chain containing all the data portions of all block
     * references. This includes the data for full-page images. Also append
     * the headers for the block references in the scratch buffer.
     */
    *fpw_lsn = InvalidXLogRecPtr as XLogRecPtr;
    block_id = 0;
    while block_id < max_registered_block_id {
        let regbuf: *mut registered_buffer = registered_buffers.offset(block_id as isize);
        let needs_backup: bool;
        let needs_data: bool;
        /* uninitialized in the C; every byte copied out is assigned first */
        let mut bkpb: XLogRecordBlockHeader = MaybeUninit::zeroed().assume_init();
        /*
         * uninitialized in the C; its three fields are assigned whenever it
         * is copied out, and the copy (SizeOfXLogRecordBlockImageHeader, 5
         * bytes) stops before the struct's one padding byte
         */
        let mut bimg: XLogRecordBlockImageHeader = MaybeUninit::zeroed().assume_init();
        /* XLogRecordBlockCompressHeader cbimg = {0}; */
        let mut cbimg: XLogRecordBlockCompressHeader =
            XLogRecordBlockCompressHeader { hole_length: 0 };
        let samerel: bool;
        let mut is_compressed: bool = false;
        let include_image: bool;

        if !(*regbuf).in_use {
            block_id += 1;
            continue;
        }

        /* Determine if this block needs to be backed up */
        if ((*regbuf).flags as c_int & REGBUF_FORCE_IMAGE) != 0 {
            needs_backup = true;
        } else if ((*regbuf).flags as c_int & REGBUF_NO_IMAGE) != 0 {
            needs_backup = false;
        } else if !doPageWrites {
            needs_backup = false;
        } else {
            /*
             * We assume page LSN is first data on *every* page that can be
             * passed to XLogInsert, whether it has the standard page layout
             * or not.
             */
            let page_lsn: XLogRecPtr = PageGetLSN((*regbuf).page);

            needs_backup = page_lsn <= RedoRecPtr;
            if !needs_backup {
                if !XLogRecPtrIsValid(*fpw_lsn) || page_lsn < *fpw_lsn {
                    *fpw_lsn = page_lsn;
                }
            }
        }

        /* Determine if the buffer data needs to included */
        if (*regbuf).rdata_len == 0 {
            needs_data = false;
        } else if ((*regbuf).flags as c_int & REGBUF_KEEP_DATA) != 0 {
            needs_data = true;
        } else {
            needs_data = !needs_backup;
        }

        /* (the int block_id and the ForkNumber are converted to uint8) */
        bkpb.id = block_id as uint8;
        bkpb.fork_flags = (*regbuf).forkno as uint8;
        bkpb.data_length = 0;

        if ((*regbuf).flags as c_int & REGBUF_WILL_INIT) == REGBUF_WILL_INIT {
            bkpb.fork_flags |= BKPBLOCK_WILL_INIT as uint8;
        }

        /*
         * If needs_backup is true or WAL checking is enabled for current
         * resource manager, log a full-page write for the current block.
         *
         * Do not force an image for a REGBUF_NO_CHANGE buffer.
         */
        if ((*regbuf).flags as c_int & REGBUF_NO_CHANGE) != 0 {
            include_image = needs_backup;
        } else {
            include_image = needs_backup || (info as c_int & XLR_CHECK_CONSISTENCY) != 0;
        }

        if include_image {
            let page: *const PageData = (*regbuf).page;
            let mut compressed_len: uint16 = 0;

            /*
             * The page needs to be backed up, so calculate its hole length
             * and offset.
             */
            if ((*regbuf).flags as c_int & REGBUF_STANDARD) != 0 {
                /* Assume we can omit data between pd_lower and pd_upper */
                let lower: uint16 = (*page.cast::<PageHeaderData>()).pd_lower;
                let upper: uint16 = (*page.cast::<PageHeaderData>()).pd_upper;

                /* (each is promoted to int, SizeOfPageHeaderData is a size_t) */
                if lower as Size >= SizeOfPageHeaderData
                    && upper as c_int > lower as c_int
                    && upper as c_int <= BLCKSZ
                {
                    bimg.hole_offset = lower;
                    /* (upper > lower: the int difference fits) */
                    cbimg.hole_length = (upper as c_int - lower as c_int) as uint16;
                } else {
                    /* No "hole" to remove */
                    bimg.hole_offset = 0;
                    cbimg.hole_length = 0;
                }
            } else {
                /* Not a standard page header, don't try to eliminate "hole" */
                bimg.hole_offset = 0;
                cbimg.hole_length = 0;
            }

            /*
             * Try to compress a block image if wal_compression is enabled
             */
            if wal_compression != WAL_COMPRESSION_NONE as c_int {
                is_compressed = XLogCompressBackupBlock(
                    page,
                    bimg.hole_offset,
                    cbimg.hole_length,
                    (&raw mut (*regbuf).compressed_page).cast::<c_void>(),
                    &raw mut compressed_len,
                );
            }

            /*
             * Fill in the remaining fields in the XLogRecordBlockHeader
             * struct
             */
            bkpb.fork_flags |= BKPBLOCK_HAS_IMAGE as uint8;

            /* Report a full page image constructed for the WAL record */
            *num_fpi = (*num_fpi).wrapping_add(1);

            /*
             * Construct XLogRecData entries for the page content.
             */
            (*rdt_datas_last).next = (&raw mut (*regbuf).bkp_rdatas).cast::<XLogRecData>();
            rdt_datas_last = (*rdt_datas_last).next;

            bimg.bimg_info = if cbimg.hole_length == 0 {
                0
            } else {
                BKPIMAGE_HAS_HOLE as uint8
            };

            /*
             * If WAL consistency checking is enabled for the resource manager
             * of this WAL record, a full-page image is included in the record
             * for the block modified. During redo, the full-page is replayed
             * only if BKPIMAGE_APPLY is set.
             */
            if needs_backup {
                bimg.bimg_info |= BKPIMAGE_APPLY as uint8;
            }

            if is_compressed {
                /* The current compression is stored in the WAL record */
                bimg.length = compressed_len;

                /* Set the compression method used for this block */
                match wal_compression as WalCompression {
                    WAL_COMPRESSION_PGLZ => {
                        bimg.bimg_info |= BKPIMAGE_COMPRESS_PGLZ as uint8;
                    }

                    WAL_COMPRESSION_LZ4 => {
                        #[cfg(USE_LZ4)]
                        {
                            bimg.bimg_info |= BKPIMAGE_COMPRESS_LZ4 as uint8;
                        }
                        #[cfg(not(USE_LZ4))]
                        {
                            elog!(ERROR, "LZ4 is not supported by this build");
                        }
                    }

                    WAL_COMPRESSION_ZSTD => {
                        #[cfg(USE_ZSTD)]
                        {
                            bimg.bimg_info |= BKPIMAGE_COMPRESS_ZSTD as uint8;
                        }
                        #[cfg(not(USE_ZSTD))]
                        {
                            elog!(ERROR, "zstd is not supported by this build");
                        }
                    }

                    WAL_COMPRESSION_NONE => {
                        Assert!(false); /* cannot happen */
                    }
                    /* no default case, so that compiler will warn */
                    /* (another value takes no branch, as in the C's switch) */
                    _ => {}
                }

                (*rdt_datas_last).data = (&raw mut (*regbuf).compressed_page).cast::<c_void>();
                (*rdt_datas_last).len = compressed_len as uint32;
            } else {
                /* (int - promoted uint16; at least 0, converted to uint16) */
                bimg.length = (BLCKSZ - cbimg.hole_length as c_int) as uint16;

                if cbimg.hole_length == 0 {
                    (*rdt_datas_last).data = page.cast::<c_void>();
                    (*rdt_datas_last).len = BLCKSZ as uint32;
                } else {
                    /* must skip the hole */
                    (*rdt_datas_last).data = page.cast::<c_void>();
                    (*rdt_datas_last).len = bimg.hole_offset as uint32;

                    (*rdt_datas_last).next =
                        (&raw mut (*regbuf).bkp_rdatas).cast::<XLogRecData>().add(1);
                    rdt_datas_last = (*rdt_datas_last).next;

                    /* (the uint16s are promoted to int) */
                    (*rdt_datas_last).data = page
                        .offset((bimg.hole_offset as c_int + cbimg.hole_length as c_int) as isize)
                        .cast::<c_void>();
                    (*rdt_datas_last).len = (BLCKSZ
                        - (bimg.hole_offset as c_int + cbimg.hole_length as c_int))
                        as uint32;
                }
            }

            total_len = total_len.wrapping_add(bimg.length as uint64);

            /* Track the WAL full page images in bytes */
            *fpi_bytes = (*fpi_bytes).wrapping_add(bimg.length as uint64);
        }

        if needs_data {
            /*
             * When copying to XLogRecordBlockHeader, the length is narrowed
             * to an uint16.  Double-check that it is still correct.
             */
            Assert!((*regbuf).rdata_len <= UINT16_MAX as uint32);

            /*
             * Link the caller-supplied rdata chain for this buffer to the
             * overall list.
             */
            bkpb.fork_flags |= BKPBLOCK_HAS_DATA as uint8;
            bkpb.data_length = (*regbuf).rdata_len as uint16;
            total_len = total_len.wrapping_add((*regbuf).rdata_len as uint64);

            (*rdt_datas_last).next = (*regbuf).rdata_head;
            rdt_datas_last = (*regbuf).rdata_tail;
        }

        if !prev_regbuf.is_null()
            && RelFileLocatorEquals((*regbuf).rlocator, (*prev_regbuf).rlocator)
        {
            samerel = true;
            bkpb.fork_flags |= BKPBLOCK_SAME_REL as uint8;
        } else {
            samerel = false;
        }
        prev_regbuf = regbuf;

        /* Ok, copy the header to the scratch buffer */
        memcpy(
            scratch.cast::<c_void>(),
            (&raw const bkpb).cast::<c_void>(),
            SizeOfXLogRecordBlockHeader,
        );
        scratch = scratch.add(SizeOfXLogRecordBlockHeader);
        if include_image {
            memcpy(
                scratch.cast::<c_void>(),
                (&raw const bimg).cast::<c_void>(),
                SizeOfXLogRecordBlockImageHeader,
            );
            scratch = scratch.add(SizeOfXLogRecordBlockImageHeader);
            if cbimg.hole_length != 0 && is_compressed {
                memcpy(
                    scratch.cast::<c_void>(),
                    (&raw const cbimg).cast::<c_void>(),
                    SizeOfXLogRecordBlockCompressHeader,
                );
                scratch = scratch.add(SizeOfXLogRecordBlockCompressHeader);
            }
        }
        if !samerel {
            memcpy(
                scratch.cast::<c_void>(),
                (&raw const (*regbuf).rlocator).cast::<c_void>(),
                size_of::<RelFileLocator>(),
            );
            scratch = scratch.add(size_of::<RelFileLocator>());
        }
        memcpy(
            scratch.cast::<c_void>(),
            (&raw const (*regbuf).block).cast::<c_void>(),
            size_of::<BlockNumber>(),
        );
        scratch = scratch.add(size_of::<BlockNumber>());
        block_id += 1;
    }

    /* followed by the record's origin, if any */
    if (curinsert_flags as c_int & XLOG_INCLUDE_ORIGIN) != 0
        && replorigin_xact_state.origin as c_int != InvalidReplOriginId
    {
        /* *(scratch++) = (char) XLR_BLOCK_ID_ORIGIN; */
        *scratch = XLR_BLOCK_ID_ORIGIN as c_char;
        scratch = scratch.add(1);
        /* (sizeof(replorigin_xact_state.origin)) */
        memcpy(
            scratch.cast::<c_void>(),
            (&raw const replorigin_xact_state.origin).cast::<c_void>(),
            size_of::<ReplOriginId>(),
        );
        scratch = scratch.add(size_of::<ReplOriginId>());
    }

    /* followed by toplevel XID, if not already included in previous record */
    if IsSubxactTopXidLogPending() {
        let xid: TransactionId = GetTopTransactionIdIfAny();

        /* Set the flag that the top xid is included in the WAL */
        *topxid_included = true;

        /* *(scratch++) = (char) XLR_BLOCK_ID_TOPLEVEL_XID; */
        *scratch = XLR_BLOCK_ID_TOPLEVEL_XID as c_char;
        scratch = scratch.add(1);
        memcpy(
            scratch.cast::<c_void>(),
            (&raw const xid).cast::<c_void>(),
            size_of::<TransactionId>(),
        );
        scratch = scratch.add(size_of::<TransactionId>());
    }

    /* followed by main data, if any */
    if mainrdata_len > 0 {
        if mainrdata_len > 255 {
            let mainrdata_len_4b: uint32;

            if mainrdata_len > PG_UINT32_MAX as uint64 {
                ereport!(
                    ERROR,
                    errmsg_internal!("too much WAL data"),
                    errdetail_internal!(
                        "Main data length is %llu bytes for a maximum of %u bytes.",
                        mainrdata_len,
                        PG_UINT32_MAX as c_uint
                    )
                );
            }

            mainrdata_len_4b = mainrdata_len as uint32;
            /* *(scratch++) = (char) XLR_BLOCK_ID_DATA_LONG; */
            *scratch = XLR_BLOCK_ID_DATA_LONG as c_char;
            scratch = scratch.add(1);
            memcpy(
                scratch.cast::<c_void>(),
                (&raw const mainrdata_len_4b).cast::<c_void>(),
                size_of::<uint32>(),
            );
            scratch = scratch.add(size_of::<uint32>());
        } else {
            /* *(scratch++) = (char) XLR_BLOCK_ID_DATA_SHORT; */
            *scratch = XLR_BLOCK_ID_DATA_SHORT as c_char;
            scratch = scratch.add(1);
            /* *(scratch++) = (uint8) mainrdata_len; */
            *scratch = mainrdata_len as uint8 as c_char;
            scratch = scratch.add(1);
        }
        (*rdt_datas_last).next = mainrdata_head;
        rdt_datas_last = mainrdata_last;
        total_len = total_len.wrapping_add(mainrdata_len);
    }
    (*rdt_datas_last).next = null_mut();

    /* (the ptrdiff_t is converted to uint32) */
    hdr_rdt.len = scratch.offset_from(hdr_scratch) as uint32;
    total_len = total_len.wrapping_add(hdr_rdt.len as uint64);

    /*
     * Calculate CRC of the data
     *
     * Note that the record header isn't added into the CRC initially since we
     * don't know the prev-link yet.  Thus, the CRC will represent the CRC of
     * the whole record in the order: rdata, then backup blocks, then record
     * header.
     */
    /*
     * PERF: 19.0 computes the CRC here, as the following comment-out shows.
     * Its only caller, XLogInsert(), passes the record on to
     * XLogInsertRecordDeferredCrc(), which computes the same CRC over the
     * same bytes, in the same order (xlog.rs, crc_of_rdata_chain() and the
     * copy-then-CRC path); xl_crc is left at 0 until then.
     *
     * INIT_CRC32C(rdata_crc);
     * COMP_CRC32C(rdata_crc, hdr_scratch + SizeOfXLogRecord, hdr_rdt.len - SizeOfXLogRecord);
     * for (rdt = hdr_rdt.next; rdt != NULL; rdt = rdt->next)
     *     COMP_CRC32C(rdata_crc, rdt->data, rdt->len);
     */
    INIT_CRC32C(&raw mut rdata_crc);

    /*
     * Ensure that the XLogRecord is not too large.
     *
     * XLogReader machinery is only able to handle records up to a certain
     * size (ignoring machine resource limitations), so make sure that we will
     * not emit records larger than the sizes advertised to be supported.
     */
    if total_len > XLogRecordMaxSize as uint64 {
        /* (rmid and info are promoted to int) */
        ereport!(
            ERROR,
            errmsg_internal!("oversized WAL record"),
            errdetail_internal!(
                "WAL record would be %llu bytes (of maximum %u bytes); rmid %u flags %u.",
                total_len,
                XLogRecordMaxSize as c_uint,
                rmid as c_int as c_uint,
                info as c_int as c_uint
            )
        );
    }

    /*
     * Fill in the fields in the record header. Prev-link is filled in later,
     * once we know where in the WAL the record will be inserted. The CRC does
     * not include the record header yet.
     */
    (*rechdr).xl_xid = GetCurrentTransactionIdIfAny();
    (*rechdr).xl_tot_len = total_len as uint32;
    (*rechdr).xl_info = info;
    (*rechdr).xl_rmid = rmid;
    (*rechdr).xl_prev = InvalidXLogRecPtr as XLogRecPtr;
    (*rechdr).xl_crc = rdata_crc;

    &raw mut hdr_rdt
}

/*
 * Create a compressed version of a backup block image.
 *
 * Returns false if compression fails (i.e., compressed result is actually
 * bigger than original). Otherwise, returns true and sets 'dlen' to
 * the length of compressed block image.
 */
/*
 * PERF: never inlined, so that XLogInsert()'s frame does not carry this
 * function's page-sized buffer, whose stack probe touches a cold line 8 kB
 * below the frame at every WAL record (19.0 built by clang inlines it and
 * pays the same).  Called only when wal_compression is on.
 */
#[inline(never)]
unsafe fn XLogCompressBackupBlock(
    page: *const PageData,
    hole_offset: uint16,
    hole_length: uint16,
    dest: *mut c_void,
    dlen: *mut uint16,
) -> bool {
    pg_func!(XLogCompressBackupBlock);

    /* (int - promoted uint16) */
    let orig_len: int32 = BLCKSZ - hole_length as c_int;
    let mut len: int32 = -1;
    let mut extra_bytes: int32 = 0;
    let source: *const c_void;
    let mut tmp: MaybeUninit<PGAlignedBlock> = MaybeUninit::uninit();

    if hole_length != 0 {
        let tmp_data: *mut c_char = tmp.as_mut_ptr().cast::<c_char>();

        /* must skip the hole */
        memcpy(
            tmp_data.cast::<c_void>(),
            page.cast::<c_void>(),
            hole_offset as Size,
        );
        /* (the uint16s are promoted to int; the int length to size_t) */
        memcpy(
            tmp_data.offset(hole_offset as isize).cast::<c_void>(),
            page.offset((hole_offset as c_int + hole_length as c_int) as isize)
                .cast::<c_void>(),
            (BLCKSZ - (hole_length as c_int + hole_offset as c_int)) as Size,
        );
        source = tmp_data.cast::<c_void>();

        /*
         * Extra data needs to be stored in WAL record for the compressed
         * version of block image if the hole exists.
         */
        /* (the size_t is converted to int32) */
        extra_bytes = SizeOfXLogRecordBlockCompressHeader as int32;
    } else {
        source = page.cast::<c_void>();
    }

    match wal_compression as WalCompression {
        WAL_COMPRESSION_PGLZ => {
            len = pglz_compress(
                source.cast::<c_char>(),
                orig_len,
                dest.cast::<c_char>(),
                PGLZ_strategy_default,
            );
        }

        WAL_COMPRESSION_LZ4 => {
            #[cfg(USE_LZ4)]
            {
                len = LZ4_compress_default(
                    source.cast::<c_char>(),
                    dest.cast::<c_char>(),
                    orig_len,
                    COMPRESS_BUFSIZE,
                );
                if len <= 0 {
                    len = -1; /* failure */
                }
            }
            #[cfg(not(USE_LZ4))]
            {
                elog!(ERROR, "LZ4 is not supported by this build");
            }
        }

        WAL_COMPRESSION_ZSTD => {
            #[cfg(USE_ZSTD)]
            {
                /*
                 * (the int COMPRESS_BUFSIZE and int32 orig_len are converted
                 * to size_t; the size_t result to int32, and back to size_t,
                 * sign-extended, for ZSTD_isError())
                 */
                len = ZSTD_compress(
                    dest,
                    COMPRESS_BUFSIZE as usize,
                    source,
                    orig_len as usize,
                    ZSTD_CLEVEL_DEFAULT,
                ) as int32;
                if ZSTD_isError(len as usize) != 0 {
                    len = -1; /* failure */
                }
            }
            #[cfg(not(USE_ZSTD))]
            {
                elog!(ERROR, "zstd is not supported by this build");
            }
        }

        WAL_COMPRESSION_NONE => {
            Assert!(false); /* cannot happen */
        }
        /* no default case, so that compiler will warn */
        /* (another value takes no branch, as in the C's switch) */
        _ => {}
    }

    /*
     * We recheck the actual size even if compression reports success and see
     * if the number of bytes saved by compression is larger than the length
     * of extra data needed for the compressed version of block image.
     */
    if len >= 0 && len.wrapping_add(extra_bytes) < orig_len {
        *dlen = len as uint16; /* successful compression */
        return true;
    }
    false
}

/*
 * Determine whether the buffer referenced has to be backed up.
 *
 * Since we don't yet have the insert lock, fullPageWrites and runningBackups
 * (which forces full-page writes) could change later, so the result should
 * be used for optimization purposes only.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogCheckBufferNeedsBackup(buffer: Buffer) -> bool {
    /* uninitialized in the C; GetFullPageWriteInfo() sets both */
    let mut RedoRecPtr: XLogRecPtr = 0;
    let mut doPageWrites: bool = false;
    let page: Page;

    GetFullPageWriteInfo(&raw mut RedoRecPtr, &raw mut doPageWrites);

    page = BufferGetPage(buffer);

    if doPageWrites && PageGetLSN(page) <= RedoRecPtr {
        return true; /* buffer requires backup */
    }

    false /* buffer does not need to be backed up */
}

/*
 * Write a backup block if needed when we are setting a hint. Note that
 * this may be called for a variety of page types, not just heaps.
 *
 * Callable while holding just a share-exclusive lock on the buffer
 * content. That suffices to prevent concurrent modifications of the
 * buffer. The buffer already needs to have been marked dirty by
 * MarkBufferDirtyHint().
 *
 * We only need to do something if page has not yet been full page written in
 * this checkpoint round. The LSN of the inserted wal record is returned if we
 * had to write, InvalidXLogRecPtr otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogSaveBufferForHint(buffer: Buffer, buffer_std: bool) -> XLogRecPtr {
    pg_func!(XLogSaveBufferForHint);

    let mut recptr: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let lsn: XLogRecPtr;
    let RedoRecPtr: XLogRecPtr;

    /* this also verifies that we hold an appropriate lock */
    Assert!(BufferIsDirty(buffer));

    /*
     * Update RedoRecPtr so that we can make the right decision. It's possible
     * that a new checkpoint will start just after GetRedoRecPtr(), but that
     * is ok, as the buffer is already dirty, ensuring that any BufferSync()
     * started after the buffer was marked dirty cannot complete without
     * flushing this buffer.  If a checkpoint started between marking the
     * buffer dirty and this check, we will emit an unnecessary WAL record (as
     * the buffer will be written out as part of the checkpoint), but the
     * window for that is not big.
     */
    RedoRecPtr = GetRedoRecPtr();

    /*
     * We assume page LSN is first data on *every* page that can be passed to
     * XLogInsert, whether it has the standard page layout or not.
     */
    lsn = PageGetLSN(BufferGetPage(buffer));

    if lsn <= RedoRecPtr {
        let mut flags: c_int = 0;

        XLogBeginInsert();

        if buffer_std {
            flags |= REGBUF_STANDARD;
        }

        /* (the int flags is converted to the uint8 parameter) */
        XLogRegisterBuffer(0, buffer, flags as uint8);

        recptr = XLogInsert(RM_XLOG_ID as RmgrId, XLOG_FPI_FOR_HINT as uint8);
    }

    recptr
}

/*
 * Write a WAL record containing a full image of a page. Caller is responsible
 * for writing the page to disk after calling this routine.
 *
 * Note: If you're using this function, you should be building pages in private
 * memory and writing them directly to smgr.  If you're using buffers, call
 * log_newpage_buffer instead.
 *
 * If the page follows the standard page layout, with a PageHeader and unused
 * space between pd_lower and pd_upper, set 'page_std' to true. That allows
 * the unused space to be left out from the WAL record, making it smaller.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn log_newpage(
    rlocator: *mut RelFileLocator,
    forknum: ForkNumber,
    blkno: BlockNumber,
    page: Page,
    page_std: bool,
) -> XLogRecPtr {
    let mut flags: c_int;
    let recptr: XLogRecPtr;

    flags = REGBUF_FORCE_IMAGE;
    if page_std {
        flags |= REGBUF_STANDARD;
    }

    XLogBeginInsert();
    /* (the int flags is converted to the uint8 parameter) */
    XLogRegisterBlock(0, rlocator, forknum, blkno, page, flags as uint8);
    recptr = XLogInsert(RM_XLOG_ID as RmgrId, XLOG_FPI as uint8);

    /*
     * The page may be uninitialized. If so, we can't set the LSN because that
     * would corrupt the page.
     */
    if !PageIsNew(page) {
        PageSetLSN(page, recptr);
    }

    recptr
}

/*
 * Like log_newpage(), but allows logging multiple pages in one operation.
 * It is more efficient than calling log_newpage() for each page separately,
 * because we can write multiple pages in a single WAL record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn log_newpages(
    rlocator: *mut RelFileLocator,
    forknum: ForkNumber,
    num_pages: c_int,
    blknos: *mut BlockNumber,
    pages: *mut Page,
    page_std: bool,
) {
    let mut flags: c_int;
    let mut recptr: XLogRecPtr;
    let mut i: c_int;
    let mut j: c_int;

    flags = REGBUF_FORCE_IMAGE;
    if page_std {
        flags |= REGBUF_STANDARD;
    }

    /*
     * Iterate over all the pages. They are collected into batches of
     * XLR_MAX_BLOCK_ID pages, and a single WAL-record is written for each
     * batch.
     */
    XLogEnsureRecordSpace(XLR_MAX_BLOCK_ID - 1, 0);

    i = 0;
    while i < num_pages {
        let batch_start: c_int = i;
        let mut nbatch: c_int;

        XLogBeginInsert();

        nbatch = 0;
        while nbatch < XLR_MAX_BLOCK_ID && i < num_pages {
            /* (the int nbatch and flags are converted to the uint8 parameters) */
            XLogRegisterBlock(
                nbatch as uint8,
                rlocator,
                forknum,
                *blknos.offset(i as isize),
                *pages.offset(i as isize),
                flags as uint8,
            );
            i += 1;
            nbatch += 1;
        }

        recptr = XLogInsert(RM_XLOG_ID as RmgrId, XLOG_FPI as uint8);

        j = batch_start;
        while j < i {
            /*
             * The page may be uninitialized. If so, we can't set the LSN
             * because that would corrupt the page.
             */
            if !PageIsNew(*pages.offset(j as isize)) {
                PageSetLSN(*pages.offset(j as isize), recptr);
            }
            j += 1;
        }
    }
}

/*
 * Write a WAL record containing a full image of a page.
 *
 * Caller should initialize the buffer and mark it dirty before calling this
 * function.  This function will set the page LSN.
 *
 * If the page follows the standard page layout, with a PageHeader and unused
 * space between pd_lower and pd_upper, set 'page_std' to true. That allows
 * the unused space to be left out from the WAL record, making it smaller.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn log_newpage_buffer(buffer: Buffer, page_std: bool) -> XLogRecPtr {
    let page: Page = BufferGetPage(buffer);
    /* uninitialized in the C; BufferGetTag() fills in all three */
    let mut rlocator: MaybeUninit<RelFileLocator> = MaybeUninit::uninit();
    let mut forknum: ForkNumber = 0;
    let mut blkno: BlockNumber = 0;

    /* Shared buffers should be modified in a critical section. */
    Assert!(core::ptr::read_volatile(&raw const CritSectionCount) > 0);

    BufferGetTag(
        buffer,
        rlocator.as_mut_ptr(),
        &raw mut forknum,
        &raw mut blkno,
    );

    log_newpage(rlocator.as_mut_ptr(), forknum, blkno, page, page_std)
}

/*
 * WAL-log a range of blocks in a relation.
 *
 * An image of all pages with block numbers 'startblk' <= X < 'endblk' is
 * written to the WAL. If the range is large, this is done in multiple WAL
 * records.
 *
 * If all page follows the standard page layout, with a PageHeader and unused
 * space between pd_lower and pd_upper, set 'page_std' to true. That allows
 * the unused space to be left out from the WAL records, making them smaller.
 *
 * NOTE: This function acquires exclusive-locks on the pages. Typically, this
 * is used on a newly-built relation, and the caller is holding a
 * AccessExclusiveLock on it, so no other backend can be accessing it at the
 * same time. If that's not the case, you must ensure that this does not
 * cause a deadlock through some other means.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn log_newpage_range(
    rel: Relation,
    forknum: ForkNumber,
    startblk: BlockNumber,
    endblk: BlockNumber,
    page_std: bool,
) {
    let mut flags: c_int;
    let mut blkno: BlockNumber;

    flags = REGBUF_FORCE_IMAGE;
    if page_std {
        flags |= REGBUF_STANDARD;
    }

    /*
     * Iterate over all the pages in the range. They are collected into
     * batches of XLR_MAX_BLOCK_ID pages, and a single WAL-record is written
     * for each batch.
     */
    XLogEnsureRecordSpace(XLR_MAX_BLOCK_ID - 1, 0);

    blkno = startblk;
    while blkno < endblk {
        /* uninitialized in the C; element i is read only after it is set */
        let mut bufpack: [Buffer; XLR_MAX_BLOCK_ID as usize] = [0; XLR_MAX_BLOCK_ID as usize];
        let recptr: XLogRecPtr;
        let mut nbufs: c_int;
        let mut i: c_int;

        CHECK_FOR_INTERRUPTS();

        /* Collect a batch of blocks. */
        nbufs = 0;
        while nbufs < XLR_MAX_BLOCK_ID && blkno < endblk {
            let buf: Buffer = ReadBufferExtended(rel, forknum, blkno, RBM_NORMAL, null_mut());

            LockBuffer(buf, BUFFER_LOCK_EXCLUSIVE);

            /*
             * Completely empty pages are not WAL-logged. Writing a WAL record
             * would change the LSN, and we don't want that. We want the page
             * to stay empty.
             */
            if !PageIsNew(BufferGetPage(buf)) {
                /* bufpack[nbufs++] = buf; (nbufs < XLR_MAX_BLOCK_ID) */
                *bufpack.as_mut_ptr().offset(nbufs as isize) = buf;
                nbufs += 1;
            } else {
                UnlockReleaseBuffer(buf);
            }
            /* (blkno < endblk: no wraparound) */
            blkno += 1;
        }

        /* Nothing more to do if all remaining blocks were empty. */
        if nbufs == 0 {
            break;
        }

        /* Write WAL record for this batch. */
        XLogBeginInsert();

        START_CRIT_SECTION();
        i = 0;
        while i < nbufs {
            MarkBufferDirty(*bufpack.as_ptr().offset(i as isize));
            /* (the int i and flags are converted to the uint8 parameters) */
            XLogRegisterBuffer(
                i as uint8,
                *bufpack.as_ptr().offset(i as isize),
                flags as uint8,
            );
            i += 1;
        }

        recptr = XLogInsert(RM_XLOG_ID as RmgrId, XLOG_FPI as uint8);

        i = 0;
        while i < nbufs {
            PageSetLSN(BufferGetPage(*bufpack.as_ptr().offset(i as isize)), recptr);
            i += 1;
        }

        END_CRIT_SECTION();

        i = 0;
        while i < nbufs {
            UnlockReleaseBuffer(*bufpack.as_ptr().offset(i as isize));
            i += 1;
        }
    }
}

/*
 * Allocate working buffers needed for WAL record construction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitXLogInsert() {
    if ASSERT_CHECKING {
        /*
         * Check that any records assembled can be decoded.  This is capped based
         * on what XLogReader would require at its maximum bound.  The XLOG_BLCKSZ
         * addend covers the larger allocate_recordbuf() demand.  This code path
         * is called once per backend, more than enough for this check.
         */
        /* (int + int, converted to the size_t parameter) */
        let max_required: Size =
            DecodeXLogRecordRequiredSpace((XLogRecordMaxSize + XLOG_BLCKSZ) as Size);

        Assert!(AllocSizeIsValid(max_required));
    }

    /* Initialize the working areas */
    if xloginsert_cxt.is_null() {
        xloginsert_cxt = AllocSetContextCreate(
            TopMemoryContext,
            c"WAL record construction",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    }

    if registered_buffers.is_null() {
        /* (sizeof * int: the int is converted to size_t) */
        registered_buffers = MemoryContextAllocZero(
            xloginsert_cxt,
            size_of::<registered_buffer>() * (XLR_NORMAL_MAX_BLOCK_ID + 1) as Size,
        )
        .cast::<registered_buffer>();
        max_registered_buffers = XLR_NORMAL_MAX_BLOCK_ID + 1;
    }
    if rdatas.is_null() {
        rdatas = MemoryContextAlloc(
            xloginsert_cxt,
            size_of::<XLogRecData>() * XLR_NORMAL_RDATAS as Size,
        )
        .cast::<XLogRecData>();
        max_rdatas = XLR_NORMAL_RDATAS;
    }

    /*
     * Allocate a buffer to hold the header information for a WAL record.
     */
    if hdr_scratch.is_null() {
        hdr_scratch = MemoryContextAllocZero(xloginsert_cxt, HEADER_SCRATCH_SIZE).cast::<c_char>();
    }

    /* Extra initialization for wal_debug */
    #[cfg(WAL_DEBUG)]
    InitWalDebug();
}
