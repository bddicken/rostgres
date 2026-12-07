/*-------------------------------------------------------------------------
 *
 * xlogreader.rs
 *		Generic XLog reading facility
 *
 * Portions Copyright (c) 2013-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *		src/backend/access/transam/xlogreader.rs
 *
 * NOTES
 *		See xlogreader.h for more notes on this facility.
 *
 *		This file is compiled as both front-end and backend code, so it
 *		may not use ereport, server-defined static variables, etc.
 *
 * Ported from xlogreader.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * USE_LZ4 and USE_ZSTD are cfgs of the same names (CONFIG_CFGS); both
 * branches of each #ifdef are here.  The #ifdef FRONTEND arms are not: see
 * the comment lines in their place.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{ManuallyDrop, MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{errno, memcpy};
use pg_sys::*;

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

pg_check_decl!(XLogReaderSetDecodeBuffer(_, _, _));
pg_check_decl!(XLogReaderAllocate(_, _, _, _));
pg_check_decl!(XLogReaderFree(_));
pg_check_decl!(XLogBeginRead(_, _));
pg_check_decl!(XLogReleasePreviousRecord(_));
pg_check_decl!(XLogNextRecord(_, _));
pg_check_decl!(XLogReadRecord(_, _));
pg_check_decl!(XLogReadAhead(_, _));
pg_check_decl!(XLogReaderValidatePageHeader(_, _, _));
pg_check_decl!(XLogReaderResetError(_));
pg_check_decl!(XLogFindNextRecord(_, _, _));
pg_check_decl!(WALRead(_, _, _, _, _, _));
pg_check_decl!(DecodeXLogRecordRequiredSpace(_));
pg_check_decl!(DecodeXLogRecord(_, _, _, _, _));
pg_check_decl!(XLogRecGetBlockTag(_, _, _, _, _));
pg_check_decl!(XLogRecGetBlockTagExtended(_, _, _, _, _, _));
pg_check_decl!(XLogRecGetBlockData(_, _, _));
pg_check_decl!(RestoreBlockImage(_, _, _));
pg_check_decl!(XLogRecGetFullXid(_));

/* size of the buffer allocated for error message. */
const MAX_ERRORMSG_LEN: c_int = 1000;

/*
 * Default size; large enough that typical users of XLogReader won't often need
 * to use the 'oversized' memory allocation code path.
 */
const DEFAULT_DECODE_BUFFER_SIZE: c_int = 64 * 1024;

/*
 * The calls of report_invalid_record() check their arguments against the
 * format at compile time, as pg_attribute_printf(2, 3) has the C compiler
 * do: report_invalid_record!(state, "format", args...) calls the function
 * below through pg_sys's checked call.
 */
macro_rules! report_invalid_record {
    ($state:expr, $($args:tt)+) => {
        pg_sys::__pg_printf!((report_invalid_record) ($state) $($args)+)
    };
}

/*
 * Construct a string in state->errormsg_buf explaining what's wrong with
 * the current record being read.
 */
/*
 * A C-variadic function (port/RULES.md section 3).  The list is started at
 * entry and kept unread in a ManuallyDrop (a VaList has a destructor; an
 * error could leave by longjmp, though none is raised here); vsnprintf
 * receives a va_copy of it, which starts at the first variadic argument as
 * the C's va_start does, and consumes it.  port.h's
 * `#define vsnprintf pg_vsnprintf` makes the C's call one of pg_vsnprintf.
 */
unsafe extern "C" fn report_invalid_record(
    state: *mut XLogReaderState,
    mut fmt: *const c_char,
    args: ...
) {
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    /* va_list args: the list started at entry */

    /* fmt = _(fmt); */
    fmt = gettext(fmt);

    /* va_start(args, fmt); vsnprintf(...); va_end(args); */
    pg_vsnprintf(
        (*state).errormsg_buf,
        MAX_ERRORMSG_LEN as usize,
        fmt,
        (*args).clone(),
    );

    (*state).errormsg_deferred = true;
}

/*
 * record->field, for an XLogRecord pointer that may not be aligned.  The C
 * reads the record's header in place, in readBuf, at the record's offset in
 * the page: MAXALIGNed for every record the WAL itself leads to, but
 * XLogBeginRead() accepts any position past a page header, and the C then
 * loads the fields from wherever that is (plain loads, which arm64 and x86-64
 * do at any alignment).  A Rust load through a misaligned pointer is
 * undefined, and traps with debug assertions on, so the fields are read
 * with read_unaligned(); `&raw const` makes no reference.
 */
macro_rules! rec_field {
    ($record:expr, $field:ident) => {
        (&raw const (*$record).$field).read_unaligned()
    };
}

/*
 * `&decoded->blocks[i]`: blocks[] is a flexible array member, reached
 * through a raw pointer; the index is not checked, as in the C.
 */
#[inline(always)]
unsafe fn decoded_block(decoded: *mut DecodedXLogRecord, i: c_int) -> *mut DecodedBkpBlock {
    (&raw mut (*decoded).blocks)
        .cast::<DecodedBkpBlock>()
        .offset(i as isize)
}

/*
 * Set the size of the decoding buffer.  A pointer to a caller supplied memory
 * region may also be passed in, in which case non-oversized records will be
 * decoded there.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogReaderSetDecodeBuffer(
    state: *mut XLogReaderState,
    buffer: *mut c_void,
    size: usize,
) {
    pg_func!(XLogReaderSetDecodeBuffer);
    Assert!((*state).decode_buffer.is_null());

    (*state).decode_buffer = buffer.cast::<c_char>();
    (*state).decode_buffer_size = size;
    (*state).decode_buffer_tail = buffer.cast::<c_char>();
    (*state).decode_buffer_head = buffer.cast::<c_char>();
}

/*
 * Allocate and initialize a new XLogReader.
 *
 * Returns NULL if the xlogreader couldn't be allocated.
 */
/*
 * (The parameter wal_segment_size is wal_segment_size_ here: a Rust
 * parameter cannot shadow the global of that name, xlog.c's GUC variable,
 * which the C parameter hides.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogReaderAllocate(
    wal_segment_size_: c_int,
    waldir: *const c_char,
    routine: *mut XLogReaderRoutine,
    private_data: *mut c_void,
) -> *mut XLogReaderState {
    let state: *mut XLogReaderState;

    state = palloc_extended(
        size_of::<XLogReaderState>(),
        MCXT_ALLOC_NO_OOM | MCXT_ALLOC_ZERO,
    )
    .cast::<XLogReaderState>();
    if state.is_null() {
        return null_mut();
    }

    /* initialize caller-provided support functions */
    (*state).routine = *routine;

    /*
     * Permanently allocate readBuf.  We do it this way, rather than just
     * making a static array, for two reasons: (1) no need to waste the
     * storage in most instantiations of the backend; (2) a static char array
     * isn't guaranteed to have any particular alignment, whereas
     * palloc_extended() will provide MAXALIGN'd storage.
     */
    /* (the int XLOG_BLCKSZ is converted to the Size parameter) */
    (*state).readBuf = palloc_extended(XLOG_BLCKSZ as Size, MCXT_ALLOC_NO_OOM).cast::<c_char>();
    if (*state).readBuf.is_null() {
        pfree(state.cast::<c_void>());
        return null_mut();
    }

    /* Initialize segment info. */
    WALOpenSegmentInit(
        &raw mut (*state).seg,
        &raw mut (*state).segcxt,
        wal_segment_size_,
        waldir,
    );

    /* system_identifier initialized to zeroes above */
    (*state).private_data = private_data;
    /* ReadRecPtr, EndRecPtr and readLen initialized to zeroes above */
    (*state).errormsg_buf =
        palloc_extended((MAX_ERRORMSG_LEN + 1) as Size, MCXT_ALLOC_NO_OOM).cast::<c_char>();
    if (*state).errormsg_buf.is_null() {
        pfree((*state).readBuf.cast::<c_void>());
        pfree(state.cast::<c_void>());
        return null_mut();
    }
    *(*state).errormsg_buf = 0;

    /*
     * Allocate an initial readRecordBuf of minimal size, which can later be
     * enlarged if necessary.
     */
    allocate_recordbuf(state, 0);
    state
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogReaderFree(state: *mut XLogReaderState) {
    if (*state).seg.ws_file != -1 {
        (*state).routine.segment_close.unwrap_unchecked()(state);
    }

    /* Release queued records before freeing the decode buffer */
    ResetDecoder(state);

    if !(*state).decode_buffer.is_null() && (*state).free_decode_buffer {
        pfree((*state).decode_buffer.cast::<c_void>());
    }

    pfree((*state).errormsg_buf.cast::<c_void>());
    if !(*state).readRecordBuf.is_null() {
        pfree((*state).readRecordBuf.cast::<c_void>());
    }
    pfree((*state).readBuf.cast::<c_void>());
    pfree(state.cast::<c_void>());
}

/*
 * Allocate readRecordBuf to fit a record of at least the given length.
 *
 * readRecordBufSize is set to the new buffer size.
 *
 * To avoid useless small increases, round its size to a multiple of
 * XLOG_BLCKSZ, and make sure it's at least 5*Max(BLCKSZ, XLOG_BLCKSZ) to start
 * with.  (That is enough for all "normal" records, but very large commit or
 * abort records might need more space.)
 *
 * Note: This routine should *never* be called for xl_tot_len until the header
 * of the record has been fully validated.
 */
unsafe fn allocate_recordbuf(state: *mut XLogReaderState, reclength: uint32) {
    let mut newSize: uint32 = reclength;

    /* (uint32 arithmetic: the int XLOG_BLCKSZ is converted; it wraps as in the C) */
    newSize =
        newSize.wrapping_add((XLOG_BLCKSZ as uint32).wrapping_sub(newSize % XLOG_BLCKSZ as uint32));
    /* (Max of a uint32 and an int compares and yields uint32) */
    newSize = Max(newSize, (5 * Max(BLCKSZ, XLOG_BLCKSZ)) as uint32);

    if !(*state).readRecordBuf.is_null() {
        pfree((*state).readRecordBuf.cast::<c_void>());
    }
    (*state).readRecordBuf = palloc(newSize as Size).cast::<c_char>();
    (*state).readRecordBufSize = newSize;
}

/*
 * Initialize the passed segment structs.
 */
unsafe fn WALOpenSegmentInit(
    seg: *mut WALOpenSegment,
    segcxt: *mut WALSegmentContext,
    segsize: c_int,
    waldir: *const c_char,
) {
    (*seg).ws_file = -1;
    (*seg).ws_segno = 0;
    (*seg).ws_tli = 0;

    (*segcxt).ws_segsize = segsize;
    if !waldir.is_null() {
        snprintf!(
            (&raw mut (*segcxt).ws_dir).cast::<c_char>(),
            MAXPGPATH as usize,
            "%s",
            waldir
        );
    }
}

/*
 * Begin reading WAL at 'RecPtr'.
 *
 * 'RecPtr' should point to the beginning of a valid WAL record.  Pointing at
 * the beginning of a page is also OK, if there is a new record right after
 * the page header, i.e. not a continuation.
 *
 * This does not make any attempt to read the WAL yet, and hence cannot fail.
 * If the starting address is not correct, the first call to XLogReadRecord()
 * will error out.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogBeginRead(state: *mut XLogReaderState, RecPtr: XLogRecPtr) {
    pg_func!(XLogBeginRead);
    Assert!(XLogRecPtrIsValid(RecPtr));

    ResetDecoder(state);

    /* Begin at the passed-in record pointer. */
    (*state).EndRecPtr = RecPtr;
    (*state).NextRecPtr = RecPtr;
    (*state).ReadRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    (*state).DecodeRecPtr = InvalidXLogRecPtr as XLogRecPtr;
}

/*
 * Release the last record that was returned by XLogNextRecord(), if any, to
 * free up space.  Returns the LSN past the end of the record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogReleasePreviousRecord(state: *mut XLogReaderState) -> XLogRecPtr {
    pg_func!(XLogReleasePreviousRecord);
    let mut record: *mut DecodedXLogRecord;
    let next_lsn: XLogRecPtr;

    if (*state).record.is_null() {
        return InvalidXLogRecPtr as XLogRecPtr;
    }

    /*
     * Remove it from the decoded record queue.  It must be the oldest item
     * decoded, decode_queue_head.
     */
    record = (*state).record;
    next_lsn = (*record).next_lsn;
    Assert!(record == (*state).decode_queue_head);
    (*state).record = null_mut();
    (*state).decode_queue_head = (*record).next;

    /* It might also be the newest item decoded, decode_queue_tail. */
    if (*state).decode_queue_tail == record {
        (*state).decode_queue_tail = null_mut();
    }

    /* Release the space. */
    if unlikely((*record).oversized) {
        /* It's not in the decode buffer, so free it to release space. */
        pfree(record.cast::<c_void>());
    } else {
        /* It must be the head (oldest) record in the decode buffer. */
        Assert!((*state).decode_buffer_head == record.cast::<c_char>());

        /*
         * We need to update head to point to the next record that is in the
         * decode buffer, if any, being careful to skip oversized ones
         * (they're not in the decode buffer).
         */
        record = (*record).next;
        while unlikely(!record.is_null() && (*record).oversized) {
            record = (*record).next;
        }

        if !record.is_null() {
            /* Adjust head to release space up to the next record. */
            (*state).decode_buffer_head = record.cast::<c_char>();
        } else {
            /*
             * Otherwise we might as well just reset head and tail to the
             * start of the buffer space, because we're empty.  This means
             * we'll keep overwriting the same piece of memory if we're not
             * doing any prefetching.
             */
            (*state).decode_buffer_head = (*state).decode_buffer;
            (*state).decode_buffer_tail = (*state).decode_buffer;
        }
    }

    next_lsn
}

/*
 * Attempt to read an XLOG record.
 *
 * XLogBeginRead() or XLogFindNextRecord() and then XLogReadAhead() must be
 * called before the first call to XLogNextRecord().  This functions returns
 * records and errors that were put into an internal queue by XLogReadAhead().
 *
 * On success, a record is returned.
 *
 * The returned record (or *errormsg) points to an internal buffer that's
 * valid until the next call to XLogNextRecord.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogNextRecord(
    state: *mut XLogReaderState,
    errormsg: *mut *mut c_char,
) -> *mut DecodedXLogRecord {
    pg_func!(XLogNextRecord);
    /* Release the last record returned by XLogNextRecord(). */
    XLogReleasePreviousRecord(state);

    if (*state).decode_queue_head.is_null() {
        *errormsg = null_mut();
        if (*state).errormsg_deferred {
            if *(*state).errormsg_buf != 0 {
                *errormsg = (*state).errormsg_buf;
            }
            (*state).errormsg_deferred = false;
        }

        /*
         * state->EndRecPtr is expected to have been set by the last call to
         * XLogBeginRead() or XLogNextRecord(), and is the location of the
         * error.
         */
        Assert!(XLogRecPtrIsValid((*state).EndRecPtr));

        return null_mut();
    }

    /*
     * Record this as the most recent record returned, so that we'll release
     * it next time.  This also exposes it to the traditional
     * XLogRecXXX(xlogreader) macros, which work with the decoder rather than
     * the record for historical reasons.
     */
    (*state).record = (*state).decode_queue_head;

    /*
     * Update the pointers to the beginning and one-past-the-end of this
     * record, again for the benefit of historical code that expected the
     * decoder to track this rather than accessing these fields of the record
     * itself.
     */
    (*state).ReadRecPtr = (*(*state).record).lsn;
    (*state).EndRecPtr = (*(*state).record).next_lsn;

    *errormsg = null_mut();

    (*state).record
}

/*
 * Attempt to read an XLOG record.
 *
 * XLogBeginRead() or XLogFindNextRecord() must be called before the first call
 * to XLogReadRecord().
 *
 * If the page_read callback fails to read the requested data, NULL is
 * returned.  The callback is expected to have reported the error; errormsg
 * is set to NULL.
 *
 * If the reading fails for some other reason, NULL is also returned, and
 * *errormsg is set to a string with details of the failure.
 *
 * The returned pointer (or *errormsg) points to an internal buffer that's
 * valid until the next call to XLogReadRecord.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogReadRecord(
    state: *mut XLogReaderState,
    errormsg: *mut *mut c_char,
) -> *mut XLogRecord {
    pg_func!(XLogReadRecord);
    let decoded: *mut DecodedXLogRecord;

    /*
     * Release last returned record, if there is one.  We need to do this so
     * that we can check for empty decode queue accurately.
     */
    XLogReleasePreviousRecord(state);

    /*
     * Call XLogReadAhead() in blocking mode to make sure there is something
     * in the queue, though we don't use the result.
     */
    if !XLogReaderHasQueuedRecordOrError(state) {
        XLogReadAhead(state, false /* nonblocking */);
    }

    /* Consume the head record or error. */
    decoded = XLogNextRecord(state, errormsg);
    if !decoded.is_null() {
        /*
         * This function returns a pointer to the record's header, not the
         * actual decoded record.  The caller will access the decoded record
         * through the XLogRecGetXXX() macros, which reach the decoded
         * recorded as xlogreader->record.
         */
        Assert!((*state).record == decoded);
        return &raw mut (*decoded).header;
    }

    null_mut()
}

/*
 * Allocate space for a decoded record.  The only member of the returned
 * object that is initialized is the 'oversized' flag, indicating that the
 * decoded record wouldn't fit in the decode buffer and must eventually be
 * freed explicitly.
 *
 * The caller is responsible for adjusting decode_buffer_tail with the real
 * size after successfully decoding a record into this space.  This way, if
 * decoding fails, then there is nothing to undo unless the 'oversized' flag
 * was set and pfree() must be called.
 *
 * Return NULL if there is no space in the decode buffer and allow_oversized
 * is false, or if memory allocation fails for an oversized buffer.
 */
unsafe fn XLogReadRecordAlloc(
    state: *mut XLogReaderState,
    xl_tot_len: usize,
    allow_oversized: bool,
) -> *mut DecodedXLogRecord {
    let required_space: usize = DecodeXLogRecordRequiredSpace(xl_tot_len);
    let mut decoded: *mut DecodedXLogRecord = null_mut();

    /* Allocate a circular decode buffer if we don't have one already. */
    if unlikely((*state).decode_buffer.is_null()) {
        if (*state).decode_buffer_size == 0 {
            (*state).decode_buffer_size = DEFAULT_DECODE_BUFFER_SIZE as usize;
        }
        (*state).decode_buffer = palloc((*state).decode_buffer_size).cast::<c_char>();
        (*state).decode_buffer_head = (*state).decode_buffer;
        (*state).decode_buffer_tail = (*state).decode_buffer;
        (*state).free_decode_buffer = true;
    }

    /* Try to allocate space in the circular decode buffer. */
    /*
     * (The pointer differences are ptrdiff_t, converted to size_t for the
     * subtraction from and the comparisons with the size_t operands.)
     */
    if (*state).decode_buffer_tail >= (*state).decode_buffer_head {
        /* Empty, or tail is to the right of head. */
        if required_space
            <= (*state).decode_buffer_size.wrapping_sub(
                (*state)
                    .decode_buffer_tail
                    .offset_from((*state).decode_buffer) as usize,
            )
        {
            /*-
             * There is space between tail and end.
             *
             * +-----+--------------------+-----+
             * |     |////////////////////|here!|
             * +-----+--------------------+-----+
             *       ^                    ^
             *       |                    |
             *       h                    t
             */
            decoded = (*state).decode_buffer_tail.cast::<DecodedXLogRecord>();
            (*decoded).oversized = false;
            return decoded;
        } else if required_space
            < (*state)
                .decode_buffer_head
                .offset_from((*state).decode_buffer) as usize
        {
            /*-
             * There is space between start and head.
             *
             * +-----+--------------------+-----+
             * |here!|////////////////////|     |
             * +-----+--------------------+-----+
             *       ^                    ^
             *       |                    |
             *       h                    t
             */
            decoded = (*state).decode_buffer.cast::<DecodedXLogRecord>();
            (*decoded).oversized = false;
            return decoded;
        }
    } else {
        /* Tail is to the left of head. */
        if required_space
            < (*state)
                .decode_buffer_head
                .offset_from((*state).decode_buffer_tail) as usize
        {
            /*-
             * There is space between tail and head.
             *
             * +-----+--------------------+-----+
             * |/////|here!               |/////|
             * +-----+--------------------+-----+
             *       ^                    ^
             *       |                    |
             *       t                    h
             */
            decoded = (*state).decode_buffer_tail.cast::<DecodedXLogRecord>();
            (*decoded).oversized = false;
            return decoded;
        }
    }

    /* Not enough space in the decode buffer.  Are we allowed to allocate? */
    if allow_oversized {
        decoded = palloc(required_space).cast::<DecodedXLogRecord>();
        (*decoded).oversized = true;
        return decoded;
    }

    decoded
}

/* (one value assigned to readOff is never read, as in the C) */
#[allow(unused_assignments)]
#[allow(clippy::manual_is_multiple_of)] /* the C's "RecPtr % XLOG_BLCKSZ == 0" */
unsafe fn XLogDecodeNextRecord(
    state: *mut XLogReaderState,
    nonblocking: bool,
) -> XLogPageReadResult {
    pg_func!(XLogDecodeNextRecord);
    let mut RecPtr: XLogRecPtr;
    let mut record: *mut XLogRecord;
    let mut targetPagePtr: XLogRecPtr;
    let mut randAccess: bool;
    let mut len: uint32;
    let mut total_len: uint32;
    let mut targetRecOff: uint32;
    let mut pageHeaderSize: uint32;
    let mut assembled: bool;
    let mut gotheader: bool;
    let mut readOff: c_int;
    let mut decoded: *mut DecodedXLogRecord;
    let mut errormsg: *mut c_char = null_mut(); /* not used */

    /*
     * randAccess indicates whether to verify the previous-record pointer of
     * the record we're reading.  We only do this if we're reading
     * sequentially, which is what we initially assume.
     */
    randAccess = false;

    /* reset error state */
    *(*state).errormsg_buf = 0;
    decoded = null_mut();

    (*state).abortedRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    (*state).missingContrecPtr = InvalidXLogRecPtr as XLogRecPtr;

    RecPtr = (*state).NextRecPtr;

    if XLogRecPtrIsValid((*state).DecodeRecPtr) {
        /* read the record after the one we just read */

        /*
         * NextRecPtr is pointing to end+1 of the previous WAL record.  If
         * we're at a page boundary, no more records can fit on the current
         * page. We must skip over the page header, but we can't do that until
         * we've read in the page, since the header size is variable.
         */
    } else {
        /*
         * Caller supplied a position to start at.
         *
         * In this case, NextRecPtr should already be pointing either to a
         * valid record starting position or alternatively to the beginning of
         * a page. See the header comments for XLogBeginRead.
         */
        Assert!(RecPtr % XLOG_BLCKSZ as uint64 == 0 || XRecOffIsValid(RecPtr));
        randAccess = true;
    }

    /* restart: (a goto backwards: continue 'restart) */
    'restart: loop {
        /* goto err: break 'err */
        'err: {
            (*state).nonblocking = nonblocking;
            (*state).currRecPtr = RecPtr;
            assembled = false;

            /* (the int XLOG_BLCKSZ is converted to uint64) */
            targetPagePtr = RecPtr - (RecPtr % XLOG_BLCKSZ as uint64);
            targetRecOff = (RecPtr % XLOG_BLCKSZ as uint64) as uint32;

            /*
             * Read the page containing the record into state->readBuf. Request enough
             * byte to cover the whole record header, or at least the part of it that
             * fits on the same page.
             */
            /* (Min of a size_t and an int is a size_t, converted to the int parameter) */
            readOff = ReadPageInternal(
                state,
                targetPagePtr,
                Min(
                    targetRecOff as usize + SizeOfXLogRecord,
                    XLOG_BLCKSZ as usize,
                ) as c_int,
            );
            if readOff == XLREAD_WOULDBLOCK {
                return XLREAD_WOULDBLOCK;
            } else if readOff < 0 {
                break 'err;
            }

            /*
             * ReadPageInternal always returns at least the page header, so we can
             * examine it now.
             */
            pageHeaderSize =
                XLogPageHeaderSize((*state).readBuf.cast::<XLogPageHeaderData>()) as uint32;
            if targetRecOff == 0 {
                /*
                 * At page start, so skip over page header.
                 */
                RecPtr = RecPtr.wrapping_add(pageHeaderSize as uint64);
                targetRecOff = pageHeaderSize;
            } else if targetRecOff < pageHeaderSize {
                report_invalid_record!(
                    state,
                    "invalid record offset at %X/%08X: expected at least %u, got %u",
                    /* LSN_FORMAT_ARGS(RecPtr) */
                    (RecPtr >> 32) as uint32,
                    RecPtr as uint32,
                    pageHeaderSize,
                    targetRecOff
                );
                break 'err;
            }

            if ((*(*state).readBuf.cast::<XLogPageHeaderData>()).xlp_info as c_int
                & XLP_FIRST_IS_CONTRECORD)
                != 0
                && targetRecOff == pageHeaderSize
            {
                report_invalid_record!(
                    state,
                    "contrecord is requested by %X/%08X",
                    /* LSN_FORMAT_ARGS(RecPtr) */
                    (RecPtr >> 32) as uint32,
                    RecPtr as uint32
                );
                break 'err;
            }

            /* ReadPageInternal has verified the page header */
            /* (the int readOff is converted to uint32 for the comparison) */
            Assert!(pageHeaderSize <= readOff as uint32);

            /*
             * Read the record length.
             *
             * NB: Even though we use an XLogRecord pointer here, the whole record
             * header might not fit on this page. xl_tot_len is the first field of the
             * struct, so it must be on this page (the records are MAXALIGNed), but we
             * cannot access any other fields until we've verified that we got the
             * whole header.
             */
            record = (*state)
                .readBuf
                .add((RecPtr % XLOG_BLCKSZ as uint64) as usize)
                .cast::<XLogRecord>();
            total_len = rec_field!(record, xl_tot_len);

            /*
             * If the whole record header is on this page, validate it immediately.
             * Otherwise do just a basic sanity check on xl_tot_len, and validate the
             * rest of the header after reading it from the next page.  The xl_tot_len
             * check is necessary here to ensure that we enter the "Need to reassemble
             * record" code path below; otherwise we might fail to apply
             * ValidXLogRecordHeader at all.
             */
            /* (int minus size_t is a size_t; the uint32 is converted) */
            if targetRecOff as usize <= XLOG_BLCKSZ as usize - SizeOfXLogRecord {
                if !ValidXLogRecordHeader(state, RecPtr, (*state).DecodeRecPtr, record, randAccess)
                {
                    break 'err;
                }
                gotheader = true;
            } else {
                /* There may be no next page if it's too small. */
                if (total_len as usize) < SizeOfXLogRecord {
                    report_invalid_record!(
                        state,
                        "invalid record length at %X/%08X: expected at least %u, got %u",
                        /* LSN_FORMAT_ARGS(RecPtr) */
                        (RecPtr >> 32) as uint32,
                        RecPtr as uint32,
                        SizeOfXLogRecord as uint32,
                        total_len
                    );
                    break 'err;
                }
                /* We'll validate the header once we have the next page. */
                gotheader = false;
            }

            /*
             * Try to find space to decode this record, if we can do so without
             * calling palloc.  If we can't, we'll try again below after we've
             * validated that total_len isn't garbage bytes from a recycled WAL page.
             */
            decoded =
                XLogReadRecordAlloc(state, total_len as usize, false /* allow_oversized */);
            if decoded.is_null() && nonblocking {
                /*
                 * There is no space in the circular decode buffer, and the caller is
                 * only reading ahead.  The caller should consume existing records to
                 * make space.
                 */
                return XLREAD_WOULDBLOCK;
            }

            /* (int minus uint64 is computed in uint64, then converted) */
            len = (XLOG_BLCKSZ as uint64 - RecPtr % XLOG_BLCKSZ as uint64) as uint32;
            if total_len > len {
                /* Need to reassemble record */
                let mut contdata: *mut c_char;
                let mut pageHeader: XLogPageHeader;
                let mut buffer: *mut c_char;
                let mut gotlen: uint32;

                assembled = true;

                /*
                 * We always have space for a couple of pages, enough to validate a
                 * boundary-spanning record header.
                 */
                Assert!((*state).readRecordBufSize >= XLOG_BLCKSZ as uint32 * 2);
                Assert!((*state).readRecordBufSize >= len);

                /* Copy the first fragment of the record from the first page. */
                memcpy(
                    (*state).readRecordBuf.cast::<c_void>(),
                    (*state)
                        .readBuf
                        .add((RecPtr % XLOG_BLCKSZ as uint64) as usize)
                        .cast::<c_void>(),
                    len as usize,
                );
                buffer = (*state).readRecordBuf.add(len as usize);
                gotlen = len;

                loop {
                    /* Calculate pointer to beginning of next page */
                    targetPagePtr = targetPagePtr.wrapping_add(XLOG_BLCKSZ as uint64);

                    /*
                     * Read the page header before processing the record data, so we
                     * can handle the case where the previous record ended as being a
                     * partial one.
                     */
                    readOff = ReadPageInternal(state, targetPagePtr, SizeOfXLogShortPHD as c_int);
                    if readOff == XLREAD_WOULDBLOCK {
                        return XLREAD_WOULDBLOCK;
                    } else if readOff < 0 {
                        break 'err;
                    }

                    /* (the int readOff is converted to size_t for the comparison) */
                    Assert!(SizeOfXLogShortPHD <= readOff as usize);

                    pageHeader = (*state).readBuf.cast::<XLogPageHeaderData>();

                    /*
                     * If we were expecting a continuation record and got an
                     * "overwrite contrecord" flag, that means the continuation record
                     * was overwritten with a different record.  Restart the read by
                     * assuming the address to read is the location where we found
                     * this flag; but keep track of the LSN of the record we were
                     * reading, for later verification.
                     */
                    if ((*pageHeader).xlp_info as c_int & XLP_FIRST_IS_OVERWRITE_CONTRECORD) != 0 {
                        (*state).overwrittenRecPtr = RecPtr;
                        RecPtr = targetPagePtr;
                        continue 'restart;
                    }

                    /* Check that the continuation on next page looks valid */
                    if ((*pageHeader).xlp_info as c_int & XLP_FIRST_IS_CONTRECORD) == 0 {
                        report_invalid_record!(
                            state,
                            "there is no contrecord flag at %X/%08X",
                            /* LSN_FORMAT_ARGS(RecPtr) */
                            (RecPtr >> 32) as uint32,
                            RecPtr as uint32
                        );
                        break 'err;
                    }

                    /*
                     * Cross-check that xlp_rem_len agrees with how much of the record
                     * we expect there to be left.
                     */
                    /* (uint32 arithmetic, which wraps as in the C) */
                    if (*pageHeader).xlp_rem_len == 0
                        || total_len != (*pageHeader).xlp_rem_len.wrapping_add(gotlen)
                    {
                        report_invalid_record!(
                            state,
                            "invalid contrecord length %u (expected %lld) at %X/%08X",
                            (*pageHeader).xlp_rem_len,
                            /* (long long minus uint32 is computed in long long) */
                            (total_len as c_longlong) - gotlen as c_longlong,
                            /* LSN_FORMAT_ARGS(RecPtr) */
                            (RecPtr >> 32) as uint32,
                            RecPtr as uint32
                        );
                        break 'err;
                    }

                    /* Wait for the next page to become available */
                    /* (uint32 plus size_t is a size_t; Min gives a size_t, converted to int) */
                    readOff = ReadPageInternal(
                        state,
                        targetPagePtr,
                        Min(
                            (total_len - gotlen) as usize + SizeOfXLogShortPHD,
                            XLOG_BLCKSZ as usize,
                        ) as c_int,
                    );
                    if readOff == XLREAD_WOULDBLOCK {
                        return XLREAD_WOULDBLOCK;
                    } else if readOff < 0 {
                        break 'err;
                    }

                    /* Append the continuation from this page to the buffer */
                    pageHeaderSize = XLogPageHeaderSize(pageHeader) as uint32;

                    /* (the int readOff is converted to uint32 for the comparison) */
                    if (readOff as uint32) < pageHeaderSize {
                        readOff = ReadPageInternal(state, targetPagePtr, pageHeaderSize as c_int);
                    }

                    Assert!(pageHeaderSize <= readOff as uint32);

                    contdata = (*state).readBuf.add(pageHeaderSize as usize);
                    len = XLOG_BLCKSZ as uint32 - pageHeaderSize;
                    if (*pageHeader).xlp_rem_len < len {
                        len = (*pageHeader).xlp_rem_len;
                    }

                    /* (the int readOff is converted to uint32 for the comparison) */
                    if (readOff as uint32) < pageHeaderSize + len {
                        /* (the C does not read readOff again either) */
                        readOff =
                            ReadPageInternal(state, targetPagePtr, (pageHeaderSize + len) as c_int);
                    }

                    memcpy(
                        buffer.cast::<c_void>(),
                        contdata.cast::<c_void>(),
                        len as usize,
                    );
                    buffer = buffer.add(len as usize);
                    gotlen += len;

                    /* If we just reassembled the record header, validate it. */
                    if !gotheader {
                        record = (*state).readRecordBuf.cast::<XLogRecord>();
                        if !ValidXLogRecordHeader(
                            state,
                            RecPtr,
                            (*state).DecodeRecPtr,
                            record,
                            randAccess,
                        ) {
                            break 'err;
                        }
                        gotheader = true;
                    }

                    /*
                     * We might need a bigger buffer.  We have validated the record
                     * header, in the case that it split over a page boundary.  We've
                     * also cross-checked total_len against xlp_rem_len on the second
                     * page, and verified xlp_pageaddr on both.
                     */
                    if total_len > (*state).readRecordBufSize {
                        /* uninitialized in the C; memcpy fills what is read */
                        let mut save_copy: MaybeUninit<[c_char; XLOG_BLCKSZ as usize * 2]> =
                            MaybeUninit::uninit();

                        /*
                         * Save and restore the data we already had.  It can't be more
                         * than two pages.
                         */
                        Assert!(gotlen as usize <= XLOG_BLCKSZ as usize * 2);
                        Assert!(gotlen <= (*state).readRecordBufSize);
                        memcpy(
                            save_copy.as_mut_ptr().cast::<c_void>(),
                            (*state).readRecordBuf.cast::<c_void>(),
                            gotlen as usize,
                        );
                        allocate_recordbuf(state, total_len);
                        memcpy(
                            (*state).readRecordBuf.cast::<c_void>(),
                            save_copy.as_ptr().cast::<c_void>(),
                            gotlen as usize,
                        );
                        buffer = (*state).readRecordBuf.add(gotlen as usize);
                    }

                    /* do { ... } while (gotlen < total_len); */
                    if gotlen >= total_len {
                        break;
                    }
                }
                Assert!(gotheader);

                record = (*state).readRecordBuf.cast::<XLogRecord>();
                if !ValidXLogRecord(state, record, RecPtr) {
                    break 'err;
                }

                pageHeaderSize =
                    XLogPageHeaderSize((*state).readBuf.cast::<XLogPageHeaderData>()) as uint32;
                (*state).DecodeRecPtr = RecPtr;
                /* (uint64 plus uint32 plus uintptr_t, computed in uint64) */
                (*state).NextRecPtr = targetPagePtr
                    .wrapping_add(pageHeaderSize as uint64)
                    .wrapping_add(MAXALIGN((*pageHeader).xlp_rem_len as usize) as uint64);
            } else {
                /* Wait for the record data to become available */
                /* (uint32 plus uint32 is a uint32; Min with the int gives a uint32) */
                readOff = ReadPageInternal(
                    state,
                    targetPagePtr,
                    Min(targetRecOff.wrapping_add(total_len), XLOG_BLCKSZ as uint32) as c_int,
                );
                if readOff == XLREAD_WOULDBLOCK {
                    return XLREAD_WOULDBLOCK;
                } else if readOff < 0 {
                    break 'err;
                }

                /* Record does not cross a page boundary */
                if !ValidXLogRecord(state, record, RecPtr) {
                    break 'err;
                }

                (*state).NextRecPtr = RecPtr.wrapping_add(MAXALIGN(total_len as usize) as uint64);

                (*state).DecodeRecPtr = RecPtr;
            }

            /*
             * Special processing if it's an XLOG SWITCH record
             */
            if rec_field!(record, xl_rmid) as c_int == RM_XLOG_ID as c_int
                && (rec_field!(record, xl_info) as c_int & !XLR_INFO_MASK) == XLOG_SWITCH
            {
                /* Pretend it extends to end of segment */
                /* (the int is converted to uint64) */
                (*state).NextRecPtr = (*state)
                    .NextRecPtr
                    .wrapping_add(((*state).segcxt.ws_segsize - 1) as uint64);
                (*state).NextRecPtr = (*state).NextRecPtr.wrapping_sub(XLogSegmentOffset(
                    (*state).NextRecPtr,
                    (*state).segcxt.ws_segsize,
                ));
            }

            /*
             * If we got here without a DecodedXLogRecord, it means we needed to
             * validate total_len before trusting it, but by now we've done that.
             */
            if decoded.is_null() {
                Assert!(!nonblocking);
                decoded =
                    XLogReadRecordAlloc(state, total_len as usize, true /* allow_oversized */);
                /* allocation should always happen under allow_oversized */
                Assert!(!decoded.is_null());
            }

            if DecodeXLogRecord(state, decoded, record, RecPtr, &raw mut errormsg) {
                /* Record the location of the next record. */
                (*decoded).next_lsn = (*state).NextRecPtr;

                /*
                 * If it's in the decode buffer, mark the decode buffer space as
                 * occupied.
                 */
                if !(*decoded).oversized {
                    /* The new decode buffer head must be MAXALIGNed. */
                    Assert!((*decoded).size == MAXALIGN((*decoded).size));
                    if decoded.cast::<c_char>() == (*state).decode_buffer {
                        (*state).decode_buffer_tail = (*state).decode_buffer.add((*decoded).size);
                    } else {
                        (*state).decode_buffer_tail =
                            (*state).decode_buffer_tail.add((*decoded).size);
                    }
                }

                /* Insert it into the queue of decoded records. */
                Assert!((*state).decode_queue_tail != decoded);
                if !(*state).decode_queue_tail.is_null() {
                    (*(*state).decode_queue_tail).next = decoded;
                }
                (*state).decode_queue_tail = decoded;
                if (*state).decode_queue_head.is_null() {
                    (*state).decode_queue_head = decoded;
                }
                return XLREAD_SUCCESS;
            }
        }

        /* err: */
        if assembled {
            /*
             * We get here when a record that spans multiple pages needs to be
             * assembled, but something went wrong -- perhaps a contrecord piece
             * was lost.  If caller is WAL replay, it will know where the aborted
             * record was and where to direct followup WAL to be written, marking
             * the next piece with XLP_FIRST_IS_OVERWRITE_CONTRECORD, which will
             * in turn signal downstream WAL consumers that the broken WAL record
             * is to be ignored.
             */
            (*state).abortedRecPtr = RecPtr;
            (*state).missingContrecPtr = targetPagePtr;

            /*
             * If we got here without reporting an error, make sure an error is
             * queued so that XLogPrefetcherReadRecord() doesn't bring us back a
             * second time and clobber the above state.
             */
            (*state).errormsg_deferred = true;
        }

        if !decoded.is_null() && (*decoded).oversized {
            pfree(decoded.cast::<c_void>());
        }

        /*
         * Invalidate the read state. We might read from a different source after
         * failure.
         */
        XLogReaderInvalReadState(state);

        /*
         * If an error was written to errormsg_buf, it'll be returned to the
         * caller of XLogReadRecord() after all successfully decoded records from
         * the read queue.
         */

        return XLREAD_FAIL;
    }
}

/*
 * Try to decode the next available record, and return it.  The record will
 * also be returned to XLogNextRecord(), which must be called to 'consume'
 * each record.
 *
 * If nonblocking is true, may return NULL due to lack of data or WAL decoding
 * space.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogReadAhead(
    state: *mut XLogReaderState,
    nonblocking: bool,
) -> *mut DecodedXLogRecord {
    pg_func!(XLogReadAhead);
    let result: XLogPageReadResult;

    if (*state).errormsg_deferred {
        return null_mut();
    }

    result = XLogDecodeNextRecord(state, nonblocking);
    if result == XLREAD_SUCCESS {
        Assert!(!(*state).decode_queue_tail.is_null());
        return (*state).decode_queue_tail;
    }

    null_mut()
}

/*
 * Read a single xlog page including at least [pageptr, reqLen] of valid data
 * via the page_read() callback.
 *
 * Returns XLREAD_FAIL if the required page cannot be read for some
 * reason; errormsg_buf is set in that case (unless the error occurs in the
 * page_read callback).
 *
 * Returns XLREAD_WOULDBLOCK if the requested data can't be read without
 * waiting.  This can be returned only if the installed page_read callback
 * respects the state->nonblocking flag, and cannot read the requested data
 * immediately.
 *
 * We fetch the page from a reader-local cache if we know we have the required
 * data and if there hasn't been any error since caching the data.
 */
#[allow(clippy::manual_is_multiple_of)] /* the C's "(pageptr % XLOG_BLCKSZ) == 0" */
unsafe fn ReadPageInternal(
    state: *mut XLogReaderState,
    pageptr: XLogRecPtr,
    reqLen: c_int,
) -> c_int {
    pg_func!(ReadPageInternal);
    let mut readLen: c_int;
    let targetPageOff: uint32;
    let mut targetSegNo: XLogSegNo = 0; /* uninitialized in the C; XLByteToSeg sets it */
    let hdr: XLogPageHeader;

    Assert!((pageptr % XLOG_BLCKSZ as uint64) == 0);

    XLByteToSeg(pageptr, &raw mut targetSegNo, (*state).segcxt.ws_segsize);
    targetPageOff = XLogSegmentOffset(pageptr, (*state).segcxt.ws_segsize) as uint32;

    'err: {
        /* check whether we have all the requested data already */
        /* (the int reqLen is converted to uint32 for the comparison) */
        if targetSegNo == (*state).seg.ws_segno
            && targetPageOff == (*state).segoff
            && reqLen as uint32 <= (*state).readLen
        {
            return (*state).readLen as c_int;
        }

        /*
         * Invalidate contents of internal buffer before read attempt.  Just set
         * the length to 0, rather than a full XLogReaderInvalReadState(), so we
         * don't forget the segment we last successfully read.
         */
        (*state).readLen = 0;

        /*
         * Data is not in our buffer.
         *
         * Every time we actually read the segment, even if we looked at parts of
         * it before, we need to do verification as the page_read callback might
         * now be rereading data from a different source.
         *
         * Whenever switching to a new WAL segment, we read the first page of the
         * file and validate its header, even if that's not where the target
         * record is.  This is so that we can check the additional identification
         * info that is present in the first page's "long" header.
         */
        if targetSegNo != (*state).seg.ws_segno && targetPageOff != 0 {
            let targetSegmentPtr: XLogRecPtr = pageptr - targetPageOff as uint64;

            readLen = (*state).routine.page_read.unwrap_unchecked()(
                state,
                targetSegmentPtr,
                XLOG_BLCKSZ,
                (*state).currRecPtr,
                (*state).readBuf,
            );
            if readLen == XLREAD_WOULDBLOCK {
                return XLREAD_WOULDBLOCK;
            } else if readLen < 0 {
                break 'err;
            }

            /* we can be sure to have enough WAL available, we scrolled back */
            Assert!(readLen == XLOG_BLCKSZ);

            if !XLogReaderValidatePageHeader(state, targetSegmentPtr, (*state).readBuf) {
                break 'err;
            }
        }

        /*
         * First, read the requested data length, but at least a short page header
         * so that we can validate it.
         */
        /* (Max of an int and a size_t is a size_t, converted to the int parameter) */
        readLen = (*state).routine.page_read.unwrap_unchecked()(
            state,
            pageptr,
            Max(reqLen as usize, SizeOfXLogShortPHD) as c_int,
            (*state).currRecPtr,
            (*state).readBuf,
        );
        if readLen == XLREAD_WOULDBLOCK {
            return XLREAD_WOULDBLOCK;
        } else if readLen < 0 {
            break 'err;
        }

        Assert!(readLen <= XLOG_BLCKSZ);

        /* Do we have enough data to check the header length? */
        /* (the int readLen is converted to size_t for the comparison) */
        if readLen as usize <= SizeOfXLogShortPHD {
            break 'err;
        }

        Assert!(readLen >= reqLen);

        hdr = (*state).readBuf.cast::<XLogPageHeaderData>();

        /* still not enough */
        /* (the int readLen is converted to size_t for the comparison) */
        if (readLen as usize) < XLogPageHeaderSize(hdr) {
            readLen = (*state).routine.page_read.unwrap_unchecked()(
                state,
                pageptr,
                XLogPageHeaderSize(hdr) as c_int,
                (*state).currRecPtr,
                (*state).readBuf,
            );
            if readLen == XLREAD_WOULDBLOCK {
                return XLREAD_WOULDBLOCK;
            } else if readLen < 0 {
                break 'err;
            }
        }

        /*
         * Now that we know we have the full header, validate it.
         */
        if !XLogReaderValidatePageHeader(state, pageptr, hdr.cast::<c_char>()) {
            break 'err;
        }

        /* update read state information */
        (*state).seg.ws_segno = targetSegNo;
        (*state).segoff = targetPageOff;
        (*state).readLen = readLen as uint32;

        return readLen;
    }

    /* err: */
    XLogReaderInvalReadState(state);

    XLREAD_FAIL
}

/*
 * Invalidate the xlogreader's read state to force a re-read.
 */
unsafe fn XLogReaderInvalReadState(state: *mut XLogReaderState) {
    (*state).seg.ws_segno = 0;
    (*state).segoff = 0;
    (*state).readLen = 0;
}

/*
 * Validate an XLOG record header.
 *
 * This is just a convenience subroutine to avoid duplicated code in
 * XLogReadRecord.  It's not intended for use from anywhere else.
 */
unsafe fn ValidXLogRecordHeader(
    state: *mut XLogReaderState,
    RecPtr: XLogRecPtr,
    PrevRecPtr: XLogRecPtr,
    record: *mut XLogRecord,
    randAccess: bool,
) -> bool {
    /* (the uint32 is converted to size_t for the comparison) */
    if (rec_field!(record, xl_tot_len) as usize) < SizeOfXLogRecord {
        report_invalid_record!(
            state,
            "invalid record length at %X/%08X: expected at least %u, got %u",
            /* LSN_FORMAT_ARGS(RecPtr) */
            (RecPtr >> 32) as uint32,
            RecPtr as uint32,
            SizeOfXLogRecord as uint32,
            rec_field!(record, xl_tot_len)
        );
        return false;
    }
    if !RmgrIdIsValid(rec_field!(record, xl_rmid) as c_int) {
        report_invalid_record!(
            state,
            "invalid resource manager ID %u at %X/%08X",
            /* (the uint8 is promoted to int; %u reads it as unsigned) */
            rec_field!(record, xl_rmid) as c_uint,
            /* LSN_FORMAT_ARGS(RecPtr) */
            (RecPtr >> 32) as uint32,
            RecPtr as uint32
        );
        return false;
    }
    if randAccess {
        /*
         * We can't exactly verify the prev-link, but surely it should be less
         * than the record's own address.
         */
        if rec_field!(record, xl_prev) >= RecPtr {
            report_invalid_record!(
                state,
                "record with incorrect prev-link %X/%08X at %X/%08X",
                /* LSN_FORMAT_ARGS(record->xl_prev) */
                (rec_field!(record, xl_prev) >> 32) as uint32,
                rec_field!(record, xl_prev) as uint32,
                /* LSN_FORMAT_ARGS(RecPtr) */
                (RecPtr >> 32) as uint32,
                RecPtr as uint32
            );
            return false;
        }
    } else {
        /*
         * Record's prev-link should exactly match our previous location. This
         * check guards against torn WAL pages where a stale but valid-looking
         * WAL record starts on a sector boundary.
         */
        if rec_field!(record, xl_prev) != PrevRecPtr {
            report_invalid_record!(
                state,
                "record with incorrect prev-link %X/%08X at %X/%08X",
                /* LSN_FORMAT_ARGS(record->xl_prev) */
                (rec_field!(record, xl_prev) >> 32) as uint32,
                rec_field!(record, xl_prev) as uint32,
                /* LSN_FORMAT_ARGS(RecPtr) */
                (RecPtr >> 32) as uint32,
                RecPtr as uint32
            );
            return false;
        }
    }

    true
}

/*
 * CRC-check an XLOG record.  We do not believe the contents of an XLOG
 * record (other than to the minimal extent of computing the amount of
 * data to read in) until we've checked the CRCs.
 *
 * We assume all of the record (that is, xl_tot_len bytes) has been read
 * into memory at *record.  Also, ValidXLogRecordHeader() has accepted the
 * record's header, which means in particular that xl_tot_len is at least
 * SizeOfXLogRecord.
 */
unsafe fn ValidXLogRecord(
    state: *mut XLogReaderState,
    record: *mut XLogRecord,
    recptr: XLogRecPtr,
) -> bool {
    pg_func!(ValidXLogRecord);
    let mut crc: pg_crc32c = 0; /* uninitialized in the C; INIT_CRC32C sets it */

    Assert!(rec_field!(record, xl_tot_len) as usize >= SizeOfXLogRecord);

    /* Calculate the CRC */
    INIT_CRC32C(&raw mut crc);
    /* (uint32 minus size_t is computed in size_t) */
    COMP_CRC32C(
        &raw mut crc,
        record.cast::<c_char>().add(SizeOfXLogRecord),
        rec_field!(record, xl_tot_len) as usize - SizeOfXLogRecord,
    );
    /* include the record header last */
    COMP_CRC32C(
        &raw mut crc,
        record.cast::<c_char>(),
        offset_of!(XLogRecord, xl_crc),
    );
    FIN_CRC32C(&raw mut crc);

    if !EQ_CRC32C(rec_field!(record, xl_crc), crc) {
        report_invalid_record!(
            state,
            "incorrect resource manager data checksum in record at %X/%08X",
            /* LSN_FORMAT_ARGS(recptr) */
            (recptr >> 32) as uint32,
            recptr as uint32
        );
        return false;
    }

    true
}

/*
 * Validate a page header.
 *
 * Check if 'phdr' is valid as the header of the XLog page at position
 * 'recptr'.
 */
#[allow(clippy::manual_is_multiple_of)] /* the C's "(recptr % XLOG_BLCKSZ) == 0" */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogReaderValidatePageHeader(
    state: *mut XLogReaderState,
    recptr: XLogRecPtr,
    phdr: *mut c_char,
) -> bool {
    pg_func!(XLogReaderValidatePageHeader);
    let mut segno: XLogSegNo = 0; /* uninitialized in the C; XLByteToSeg sets it */
    let offset: int32;
    let hdr: XLogPageHeader = phdr.cast::<XLogPageHeaderData>();

    Assert!((recptr % XLOG_BLCKSZ as uint64) == 0);

    XLByteToSeg(recptr, &raw mut segno, (*state).segcxt.ws_segsize);
    offset = XLogSegmentOffset(recptr, (*state).segcxt.ws_segsize) as int32;

    /* (the uint16 is promoted to int for the comparison) */
    if (*hdr).xlp_magic as c_int != XLOG_PAGE_MAGIC {
        /* uninitialized in the C; XLogFileName() fills it */
        let mut fname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];

        XLogFileName(
            fname.as_mut_ptr(),
            (*state).seg.ws_tli,
            segno,
            (*state).segcxt.ws_segsize,
        );

        report_invalid_record!(
            state,
            "invalid magic number %04X in WAL segment %s, LSN %X/%08X, offset %u",
            /* (the uint16 is promoted to int; %X reads it as unsigned) */
            (*hdr).xlp_magic as c_uint,
            fname.as_ptr(),
            /* LSN_FORMAT_ARGS(recptr) */
            (recptr >> 32) as uint32,
            recptr as uint32,
            /* (the int32 is passed for %u, read as unsigned) */
            offset as c_uint
        );
        return false;
    }

    if ((*hdr).xlp_info as c_int & !XLP_ALL_FLAGS) != 0 {
        /* uninitialized in the C; XLogFileName() fills it */
        let mut fname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];

        XLogFileName(
            fname.as_mut_ptr(),
            (*state).seg.ws_tli,
            segno,
            (*state).segcxt.ws_segsize,
        );

        report_invalid_record!(
            state,
            "invalid info bits %04X in WAL segment %s, LSN %X/%08X, offset %u",
            /* (the uint16 is promoted to int; %X reads it as unsigned) */
            (*hdr).xlp_info as c_uint,
            fname.as_ptr(),
            /* LSN_FORMAT_ARGS(recptr) */
            (recptr >> 32) as uint32,
            recptr as uint32,
            /* (the int32 is passed for %u, read as unsigned) */
            offset as c_uint
        );
        return false;
    }

    if ((*hdr).xlp_info as c_int & XLP_LONG_HEADER) != 0 {
        let longhdr: XLogLongPageHeader = hdr.cast::<XLogLongPageHeaderData>();

        if (*state).system_identifier != 0 && (*longhdr).xlp_sysid != (*state).system_identifier {
            report_invalid_record!(
                state,
                "WAL file is from different database system: WAL file database system identifier is %llu, pg_control database system identifier is %llu",
                (*longhdr).xlp_sysid,
                (*state).system_identifier
            );
            return false;
        } else if (*longhdr).xlp_seg_size != (*state).segcxt.ws_segsize as uint32 {
            /* (the int ws_segsize is converted to uint32 for the comparison) */
            report_invalid_record!(
                state,
                "WAL file is from different database system: incorrect segment size in page header"
            );
            return false;
        } else if (*longhdr).xlp_xlog_blcksz != XLOG_BLCKSZ as uint32 {
            /* (the int XLOG_BLCKSZ is converted to uint32 for the comparison) */
            report_invalid_record!(
                state,
                "WAL file is from different database system: incorrect XLOG_BLCKSZ in page header"
            );
            return false;
        }
    } else if offset == 0 {
        /* uninitialized in the C; XLogFileName() fills it */
        let mut fname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];

        XLogFileName(
            fname.as_mut_ptr(),
            (*state).seg.ws_tli,
            segno,
            (*state).segcxt.ws_segsize,
        );

        /* hmm, first page of file doesn't have a long header? */
        report_invalid_record!(
            state,
            "invalid info bits %04X in WAL segment %s, LSN %X/%08X, offset %u",
            /* (the uint16 is promoted to int; %X reads it as unsigned) */
            (*hdr).xlp_info as c_uint,
            fname.as_ptr(),
            /* LSN_FORMAT_ARGS(recptr) */
            (recptr >> 32) as uint32,
            recptr as uint32,
            /* (the int32 is passed for %u, read as unsigned) */
            offset as c_uint
        );
        return false;
    }

    /*
     * Check that the address on the page agrees with what we expected. This
     * check typically fails when an old WAL segment is recycled, and hasn't
     * yet been overwritten with new data yet.
     */
    if (*hdr).xlp_pageaddr != recptr {
        /* uninitialized in the C; XLogFileName() fills it */
        let mut fname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];

        XLogFileName(
            fname.as_mut_ptr(),
            (*state).seg.ws_tli,
            segno,
            (*state).segcxt.ws_segsize,
        );

        report_invalid_record!(
            state,
            "unexpected pageaddr %X/%08X in WAL segment %s, LSN %X/%08X, offset %u",
            /* LSN_FORMAT_ARGS(hdr->xlp_pageaddr) */
            ((*hdr).xlp_pageaddr >> 32) as uint32,
            (*hdr).xlp_pageaddr as uint32,
            fname.as_ptr(),
            /* LSN_FORMAT_ARGS(recptr) */
            (recptr >> 32) as uint32,
            recptr as uint32,
            /* (the int32 is passed for %u, read as unsigned) */
            offset as c_uint
        );
        return false;
    }

    /*
     * Since child timelines are always assigned a TLI greater than their
     * immediate parent's TLI, we should never see TLI go backwards across
     * successive pages of a consistent WAL sequence.
     *
     * Sometimes we re-read a segment that's already been (partially) read. So
     * we only verify TLIs for pages that are later than the last remembered
     * LSN.
     */
    if recptr > (*state).latestPagePtr {
        if (*hdr).xlp_tli < (*state).latestPageTLI {
            /* uninitialized in the C; XLogFileName() fills it */
            let mut fname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];

            XLogFileName(
                fname.as_mut_ptr(),
                (*state).seg.ws_tli,
                segno,
                (*state).segcxt.ws_segsize,
            );

            report_invalid_record!(
                state,
                "out-of-sequence timeline ID %u (after %u) in WAL segment %s, LSN %X/%08X, offset %u",
                (*hdr).xlp_tli,
                (*state).latestPageTLI,
                fname.as_ptr(),
                /* LSN_FORMAT_ARGS(recptr) */
                (recptr >> 32) as uint32,
                recptr as uint32,
                /* (the int32 is passed for %u, read as unsigned) */
                offset as c_uint
            );
            return false;
        }
    }
    (*state).latestPagePtr = recptr;
    (*state).latestPageTLI = (*hdr).xlp_tli;

    true
}

/*
 * Forget about an error produced by XLogReaderValidatePageHeader().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogReaderResetError(state: *mut XLogReaderState) {
    *(*state).errormsg_buf = 0;
    (*state).errormsg_deferred = false;
}

/*
 * Find the first record with an lsn >= RecPtr.
 *
 * This is different from XLogBeginRead() in that RecPtr doesn't need to point
 * to a valid record boundary.  Useful for checking whether RecPtr is a valid
 * xlog address for reading, and to find the first valid address after some
 * address when dumping records for debugging purposes.
 *
 * This positions the reader, like XLogBeginRead(), so that the next call to
 * XLogReadRecord() will read the next valid record.
 *
 * On failure, InvalidXLogRecPtr is returned, and *errormsg is set to a string
 * with details of the failure.
 *
 * When set, *errormsg points to an internal buffer that's valid until the next
 * call to XLogReadRecord.
 */
/* (the initial value of found is never read, as in the C) */
#[allow(unused_assignments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogFindNextRecord(
    state: *mut XLogReaderState,
    RecPtr: XLogRecPtr,
    errormsg: *mut *mut c_char,
) -> XLogRecPtr {
    pg_func!(XLogFindNextRecord);
    let mut tmpRecPtr: XLogRecPtr;
    let mut found: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut header: XLogPageHeader;

    *errormsg = null_mut();

    Assert!(XLogRecPtrIsValid(RecPtr));

    /* Make sure ReadPageInternal() can't return XLREAD_WOULDBLOCK. */
    (*state).nonblocking = false;

    'err: {
        /*
         * skip over potential continuation data, keeping in mind that it may span
         * multiple pages
         */
        tmpRecPtr = RecPtr;
        loop {
            let targetPagePtr: XLogRecPtr;
            let targetRecOff: c_int;
            let pageHeaderSize: uint32;
            let mut readLen: c_int;

            /*
             * Compute targetRecOff. It should typically be equal or greater than
             * short page-header since a valid record can't start anywhere before
             * that, except when caller has explicitly specified the offset that
             * falls somewhere there or when we are skipping multi-page
             * continuation record. It doesn't matter though because
             * ReadPageInternal() is prepared to handle that and will read at
             * least short page-header worth of data
             */
            /* (the uint64 remainder is converted to int) */
            targetRecOff = (tmpRecPtr % XLOG_BLCKSZ as uint64) as c_int;

            /* scroll back to page boundary */
            /* (the int is converted to uint64) */
            targetPagePtr = tmpRecPtr - targetRecOff as uint64;

            /* Read the page containing the record */
            readLen = ReadPageInternal(state, targetPagePtr, targetRecOff);
            if readLen < 0 {
                break 'err;
            }

            header = (*state).readBuf.cast::<XLogPageHeaderData>();

            pageHeaderSize = XLogPageHeaderSize(header) as uint32;

            /* make sure we have enough data for the page header */
            readLen = ReadPageInternal(state, targetPagePtr, pageHeaderSize as c_int);
            if readLen < 0 {
                break 'err;
            }

            /* skip over potential continuation data */
            if ((*header).xlp_info as c_int & XLP_FIRST_IS_CONTRECORD) != 0 {
                /*
                 * If the length of the remaining continuation data is more than
                 * what can fit in this page, the continuation record crosses over
                 * this page. Read the next page and try again. xlp_rem_len in the
                 * next page header will contain the remaining length of the
                 * continuation data
                 *
                 * Note that record headers are MAXALIGN'ed
                 */
                /* (int minus uint32 is a uint32, converted to uintptr_t) */
                if MAXALIGN((*header).xlp_rem_len as usize)
                    >= (XLOG_BLCKSZ as uint32).wrapping_sub(pageHeaderSize) as usize
                {
                    tmpRecPtr = targetPagePtr.wrapping_add(XLOG_BLCKSZ as uint64);
                } else {
                    /*
                     * The previous continuation record ends in this page. Set
                     * tmpRecPtr to point to the first valid record
                     */
                    tmpRecPtr = targetPagePtr
                        .wrapping_add(pageHeaderSize as uint64)
                        .wrapping_add(MAXALIGN((*header).xlp_rem_len as usize) as uint64);
                    break;
                }
            } else {
                tmpRecPtr = targetPagePtr.wrapping_add(pageHeaderSize as uint64);
                break;
            }
        }

        /*
         * we know now that tmpRecPtr is an address pointing to a valid XLogRecord
         * because either we're at the first record after the beginning of a page
         * or we just jumped over the remaining data of a continuation.
         */
        XLogBeginRead(state, tmpRecPtr);
        while !XLogReadRecord(state, errormsg).is_null() {
            /* past the record we've found, break out */
            if RecPtr <= (*state).ReadRecPtr {
                /* Rewind the reader to the beginning of the last record. */
                found = (*state).ReadRecPtr;
                XLogBeginRead(state, found);
                return found;
            }
        }
    }

    /* err: */
    XLogReaderInvalReadState(state);

    /*
     * We may have reported errors due to invalid WAL header, propagate the
     * error message to the caller.
     */
    if (*state).errormsg_deferred {
        if *(*state).errormsg_buf != 0 {
            *errormsg = (*state).errormsg_buf;
        }
        (*state).errormsg_deferred = false;
    }

    InvalidXLogRecPtr as XLogRecPtr
}

/*
 * Helper function to ease writing of XLogReaderRoutine->page_read callbacks.
 * If this function is used, caller must supply a segment_open callback in
 * 'state', as that is used here.
 *
 * Read 'count' bytes into 'buf', starting at location 'startptr', from WAL
 * fetched from timeline 'tli'.
 *
 * Returns true if succeeded, false if an error occurs, in which case
 * 'errinfo' receives error details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WALRead(
    state: *mut XLogReaderState,
    buf: *mut c_char,
    startptr: XLogRecPtr,
    count: Size,
    mut tli: TimeLineID,
    errinfo: *mut WALReadError,
) -> bool {
    pg_func!(WALRead);
    let mut p: *mut c_char;
    let mut recptr: XLogRecPtr;
    let mut nbytes: Size;
    let mut io_start: instr_time;

    p = buf;
    recptr = startptr;
    nbytes = count;

    while nbytes > 0 {
        let startoff: uint32;
        let segbytes: c_int;
        let readbytes: c_int;

        startoff = XLogSegmentOffset(recptr, (*state).segcxt.ws_segsize) as uint32;

        /*
         * If the data we want is not in a segment we have open, close what we
         * have (if anything) and open the next one, using the caller's
         * provided segment_open callback.
         */
        if (*state).seg.ws_file < 0
            || !XLByteInSeg(recptr, (*state).seg.ws_segno, (*state).segcxt.ws_segsize)
            || tli != (*state).seg.ws_tli
        {
            let mut nextSegNo: XLogSegNo = 0; /* uninitialized in the C; XLByteToSeg sets it */

            if (*state).seg.ws_file >= 0 {
                (*state).routine.segment_close.unwrap_unchecked()(state);
            }

            XLByteToSeg(recptr, &raw mut nextSegNo, (*state).segcxt.ws_segsize);
            (*state).routine.segment_open.unwrap_unchecked()(state, nextSegNo, &raw mut tli);

            /* This shouldn't happen -- indicates a bug in segment_open */
            Assert!((*state).seg.ws_file >= 0);

            /* Update the current segment info. */
            (*state).seg.ws_tli = tli;
            (*state).seg.ws_segno = nextSegNo;
        }

        /* How many bytes are within this segment? */
        /* (int minus uint32 is a uint32, converted to size_t for the comparison) */
        if nbytes > ((*state).segcxt.ws_segsize as uint32).wrapping_sub(startoff) as Size {
            segbytes = ((*state).segcxt.ws_segsize as uint32).wrapping_sub(startoff) as c_int;
        } else {
            /* (the size_t is converted to int) */
            segbytes = nbytes as c_int;
        }

        /* Measure I/O timing when reading segment */
        io_start = pgstat_prepare_io_time(track_wal_io_timing);

        /* (the WaitEventIO enumerator is converted to the uint32 parameter) */
        pgstat_report_wait_start(WAIT_EVENT_WAL_READ as uint32);

        /* Reset errno first; eases reporting non-errno-affecting errors */
        *errno() = 0;
        /* (the int is converted to the size_t parameter; the ssize_t result to int) */
        readbytes = pg_pread(
            (*state).seg.ws_file,
            p.cast::<c_void>(),
            segbytes as usize,
            startoff as pgoff_t,
        ) as c_int;

        pgstat_report_wait_end();

        if readbytes <= 0 {
            (*errinfo).wre_errno = *errno();
            (*errinfo).wre_req = segbytes;
            (*errinfo).wre_read = readbytes;
            /* (the uint32 is converted to int) */
            (*errinfo).wre_off = startoff as c_int;
            (*errinfo).wre_seg = (*state).seg;
            return false;
        }

        /* (the int is converted to the uint64 parameter) */
        pgstat_count_io_op_time(
            IOOBJECT_WAL,
            IOCONTEXT_NORMAL,
            IOOP_READ,
            io_start,
            1,
            readbytes as uint64,
        );

        /* Update state for read */
        /* (the int is converted to uint64 and to size_t) */
        recptr = recptr.wrapping_add(readbytes as uint64);
        nbytes = nbytes.wrapping_sub(readbytes as Size);
        p = p.offset(readbytes as isize);
    }

    true
}

/* ----------------------------------------
 * Functions for decoding the data and block references in a record.
 * ----------------------------------------
 */

/*
 * Forget all decoded records, freeing any oversized ones.
 */
unsafe fn ResetDecoder(state: *mut XLogReaderState) {
    let mut r: *mut DecodedXLogRecord;

    /* Reset the decoded record queue, freeing any oversized records. */
    loop {
        r = (*state).decode_queue_head;
        if r.is_null() {
            break;
        }
        (*state).decode_queue_head = (*r).next;
        if (*r).oversized {
            pfree(r.cast::<c_void>());
        }
    }
    (*state).decode_queue_tail = null_mut();
    (*state).decode_queue_head = null_mut();
    (*state).record = null_mut();

    /* Reset the decode buffer to empty. */
    (*state).decode_buffer_tail = (*state).decode_buffer;
    (*state).decode_buffer_head = (*state).decode_buffer;

    /* Clear error state. */
    *(*state).errormsg_buf = 0;
    (*state).errormsg_deferred = false;
}

/*
 * Compute the maximum possible amount of padding that could be required to
 * decode a record, given xl_tot_len from the record's header.  This is the
 * amount of output buffer space that we need to decode a record, though we
 * might not finish up using it all.
 *
 * This computation is pessimistic and assumes the maximum possible number of
 * blocks, due to lack of better information.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DecodeXLogRecordRequiredSpace(xl_tot_len: usize) -> usize {
    let mut size: usize = 0;

    /* (size_t arithmetic; the int constants are converted, and it wraps as in the C) */

    /* Account for the fixed size part of the decoded record struct. */
    size = size.wrapping_add(offset_of!(DecodedXLogRecord, blocks));
    /* Account for the flexible blocks array of maximum possible size. */
    size = size.wrapping_add(size_of::<DecodedBkpBlock>() * (XLR_MAX_BLOCK_ID + 1) as usize);
    /* Account for all the raw main and block data. */
    size = size.wrapping_add(xl_tot_len);
    /* We might insert padding before main_data. */
    size = size.wrapping_add((MAXIMUM_ALIGNOF - 1) as usize);
    /* We might insert padding before each block's data. */
    size = size.wrapping_add(((MAXIMUM_ALIGNOF - 1) * (XLR_MAX_BLOCK_ID + 1)) as usize);
    /* We might insert padding at the end. */
    size = size.wrapping_add((MAXIMUM_ALIGNOF - 1) as usize);

    size
}

/*
 * read next _size bytes from record buffer, but check for overrun first.
 *
 * #define COPY_HEADER_FIELD(_dst, _size)			\
 * 	do {										\
 * 		if (remaining < _size)					\
 * 			goto shortdata_err;					\
 * 		memcpy(_dst, ptr, _size);				\
 * 		ptr += _size;							\
 * 		remaining -= _size;						\
 * 	} while(0)
 *
 * The macro uses DecodeXLogRecord's locals ptr and remaining, and its label
 * shortdata_err: they are passed first.  (remaining, a uint32, is converted
 * to size_t for the comparison; remaining -= _size is computed in size_t and
 * converted back.)
 */
macro_rules! COPY_HEADER_FIELD {
    ($shortdata_err:lifetime, $ptr:ident, $remaining:ident, $dst:expr, $size:expr) => {
        if ($remaining as usize) < $size {
            break $shortdata_err;
        }
        memcpy(($dst).cast::<c_void>(), $ptr.cast::<c_void>(), $size);
        $ptr = $ptr.add($size);
        $remaining = ($remaining as usize - $size) as uint32;
    };
}

/*
 * Decode a record.  "decoded" must point to a MAXALIGNed memory area that has
 * space for at least DecodeXLogRecordRequiredSpace(record) bytes.  On
 * success, decoded->size contains the actual space occupied by the decoded
 * record, which may turn out to be less.
 *
 * Only decoded->oversized member must be initialized already, and will not be
 * modified.  Other members will be initialized as required.
 *
 * On error, a human-readable error message is returned in *errormsg, and
 * the return value is false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DecodeXLogRecord(
    state: *mut XLogReaderState,
    decoded: *mut DecodedXLogRecord,
    record: *mut XLogRecord,
    lsn: XLogRecPtr,
    errormsg: *mut *mut c_char,
) -> bool {
    pg_func!(DecodeXLogRecord);
    /*
     * read next _size bytes from record buffer, but check for overrun first.
     */
    /* (COPY_HEADER_FIELD: see above the function) */

    let mut ptr: *mut c_char;
    let mut out: *mut c_char;
    let mut remaining: uint32;
    let mut datatotal: uint32;
    let mut rlocator: *mut RelFileLocator = null_mut();
    let mut block_id: uint8 = 0; /* uninitialized in the C; COPY_HEADER_FIELD fills it */

    /* (a struct copy; record may not be aligned: see rec_field!) */
    (*decoded).header = record.read_unaligned();
    (*decoded).lsn = lsn;
    (*decoded).next = null_mut();
    (*decoded).record_origin = InvalidReplOriginId as ReplOriginId;
    (*decoded).toplevel_xid = InvalidTransactionId;
    (*decoded).main_data = null_mut();
    (*decoded).main_data_len = 0;
    (*decoded).max_block_id = -1;
    ptr = record.cast::<c_char>();
    ptr = ptr.add(SizeOfXLogRecord);
    /* (uint32 minus size_t is computed in size_t, converted back) */
    remaining = (rec_field!(record, xl_tot_len) as usize).wrapping_sub(SizeOfXLogRecord) as uint32;

    /* goto err: break 'err; goto shortdata_err: break 'shortdata_err */
    'err: {
        'shortdata_err: {
            /* Decode the headers */
            datatotal = 0;
            while remaining > datatotal {
                COPY_HEADER_FIELD!(
                    'shortdata_err,
                    ptr,
                    remaining,
                    &raw mut block_id,
                    size_of::<uint8>()
                );

                if block_id as c_int == XLR_BLOCK_ID_DATA_SHORT {
                    /* XLogRecordDataHeaderShort */
                    let mut main_data_len: uint8 = 0; /* uninitialized in the C */

                    COPY_HEADER_FIELD!(
                        'shortdata_err,
                        ptr,
                        remaining,
                        &raw mut main_data_len,
                        size_of::<uint8>()
                    );

                    (*decoded).main_data_len = main_data_len as uint32;
                    datatotal = datatotal.wrapping_add(main_data_len as uint32);
                    break; /* by convention, the main data fragment is
                 * always last */
                } else if block_id as c_int == XLR_BLOCK_ID_DATA_LONG {
                    /* XLogRecordDataHeaderLong */
                    let mut main_data_len: uint32 = 0; /* uninitialized in the C */

                    COPY_HEADER_FIELD!(
                        'shortdata_err,
                        ptr,
                        remaining,
                        &raw mut main_data_len,
                        size_of::<uint32>()
                    );
                    (*decoded).main_data_len = main_data_len;
                    datatotal = datatotal.wrapping_add(main_data_len);
                    break; /* by convention, the main data fragment is
                 * always last */
                } else if block_id as c_int == XLR_BLOCK_ID_ORIGIN {
                    COPY_HEADER_FIELD!(
                        'shortdata_err,
                        ptr,
                        remaining,
                        &raw mut (*decoded).record_origin,
                        size_of::<ReplOriginId>()
                    );
                } else if block_id as c_int == XLR_BLOCK_ID_TOPLEVEL_XID {
                    COPY_HEADER_FIELD!(
                        'shortdata_err,
                        ptr,
                        remaining,
                        &raw mut (*decoded).toplevel_xid,
                        size_of::<TransactionId>()
                    );
                } else if block_id as c_int <= XLR_MAX_BLOCK_ID {
                    /* XLogRecordBlockHeader */
                    let blk: *mut DecodedBkpBlock;
                    let mut fork_flags: uint8 = 0; /* uninitialized in the C */

                    /* mark any intervening block IDs as not in use */
                    let mut i: c_int = (*decoded).max_block_id + 1;
                    while i < block_id as c_int {
                        (*decoded_block(decoded, i)).in_use = false;
                        i += 1;
                    }

                    if block_id as c_int <= (*decoded).max_block_id {
                        report_invalid_record!(
                            state,
                            "out-of-order block_id %u at %X/%08X",
                            /* (the uint8 is promoted to int; %u reads it as unsigned) */
                            block_id as c_uint,
                            /* LSN_FORMAT_ARGS(lsn) */
                            (lsn >> 32) as uint32,
                            lsn as uint32
                        );
                        break 'err;
                    }
                    (*decoded).max_block_id = block_id as c_int;

                    blk = decoded_block(decoded, block_id as c_int);
                    (*blk).in_use = true;
                    (*blk).apply_image = false;

                    COPY_HEADER_FIELD!(
                        'shortdata_err,
                        ptr,
                        remaining,
                        &raw mut fork_flags,
                        size_of::<uint8>()
                    );
                    /* (the int is converted to the ForkNumber enum) */
                    (*blk).forknum = (fork_flags as c_int & BKPBLOCK_FORK_MASK) as ForkNumber;
                    (*blk).flags = fork_flags;
                    (*blk).has_image = (fork_flags as c_int & BKPBLOCK_HAS_IMAGE) != 0;
                    (*blk).has_data = (fork_flags as c_int & BKPBLOCK_HAS_DATA) != 0;

                    (*blk).prefetch_buffer = InvalidBuffer;

                    COPY_HEADER_FIELD!(
                        'shortdata_err,
                        ptr,
                        remaining,
                        &raw mut (*blk).data_len,
                        size_of::<uint16>()
                    );
                    /* cross-check that the HAS_DATA flag is set iff data_length > 0 */
                    if (*blk).has_data && (*blk).data_len == 0 {
                        report_invalid_record!(
                            state,
                            "BKPBLOCK_HAS_DATA set, but no data included at %X/%08X",
                            /* LSN_FORMAT_ARGS(lsn) */
                            (lsn >> 32) as uint32,
                            lsn as uint32
                        );
                        break 'err;
                    }
                    if !(*blk).has_data && (*blk).data_len != 0 {
                        report_invalid_record!(
                            state,
                            "BKPBLOCK_HAS_DATA not set, but data length is %d at %X/%08X",
                            /* (the uint16 is promoted to int) */
                            (*blk).data_len as c_int,
                            /* LSN_FORMAT_ARGS(lsn) */
                            (lsn >> 32) as uint32,
                            lsn as uint32
                        );
                        break 'err;
                    }
                    datatotal = datatotal.wrapping_add((*blk).data_len as uint32);

                    if (*blk).has_image {
                        COPY_HEADER_FIELD!(
                            'shortdata_err,
                            ptr,
                            remaining,
                            &raw mut (*blk).bimg_len,
                            size_of::<uint16>()
                        );
                        COPY_HEADER_FIELD!(
                            'shortdata_err,
                            ptr,
                            remaining,
                            &raw mut (*blk).hole_offset,
                            size_of::<uint16>()
                        );
                        COPY_HEADER_FIELD!(
                            'shortdata_err,
                            ptr,
                            remaining,
                            &raw mut (*blk).bimg_info,
                            size_of::<uint8>()
                        );

                        (*blk).apply_image = ((*blk).bimg_info as c_int & BKPIMAGE_APPLY) != 0;

                        if BKPIMAGE_COMPRESSED((*blk).bimg_info) {
                            if ((*blk).bimg_info as c_int & BKPIMAGE_HAS_HOLE) != 0 {
                                COPY_HEADER_FIELD!(
                                    'shortdata_err,
                                    ptr,
                                    remaining,
                                    &raw mut (*blk).hole_length,
                                    size_of::<uint16>()
                                );
                            } else {
                                (*blk).hole_length = 0;
                            }
                        } else {
                            /* (int arithmetic, converted to uint16: wraps as in the C) */
                            (*blk).hole_length = (BLCKSZ - (*blk).bimg_len as c_int) as uint16;
                        }
                        datatotal = datatotal.wrapping_add((*blk).bimg_len as uint32);

                        /*
                         * cross-check that hole_offset > 0, hole_length > 0 and
                         * bimg_len < BLCKSZ if the HAS_HOLE flag is set.
                         */
                        if ((*blk).bimg_info as c_int & BKPIMAGE_HAS_HOLE) != 0
                            && ((*blk).hole_offset == 0
                                || (*blk).hole_length == 0
                                || (*blk).bimg_len as c_int == BLCKSZ)
                        {
                            report_invalid_record!(
                                state,
                                "BKPIMAGE_HAS_HOLE set, but hole offset %d length %d block image length %d at %X/%08X",
                                /* (the uint16s are promoted to int) */
                                (*blk).hole_offset as c_int,
                                (*blk).hole_length as c_int,
                                (*blk).bimg_len as c_int,
                                /* LSN_FORMAT_ARGS(lsn) */
                                (lsn >> 32) as uint32,
                                lsn as uint32
                            );
                            break 'err;
                        }

                        /*
                         * cross-check that hole_offset == 0 and hole_length == 0 if
                         * the HAS_HOLE flag is not set.
                         */
                        if ((*blk).bimg_info as c_int & BKPIMAGE_HAS_HOLE) == 0
                            && ((*blk).hole_offset != 0 || (*blk).hole_length != 0)
                        {
                            report_invalid_record!(
                                state,
                                "BKPIMAGE_HAS_HOLE not set, but hole offset %d length %d at %X/%08X",
                                /* (the uint16s are promoted to int) */
                                (*blk).hole_offset as c_int,
                                (*blk).hole_length as c_int,
                                /* LSN_FORMAT_ARGS(lsn) */
                                (lsn >> 32) as uint32,
                                lsn as uint32
                            );
                            break 'err;
                        }

                        /*
                         * Cross-check that bimg_len < BLCKSZ if it is compressed.
                         */
                        if BKPIMAGE_COMPRESSED((*blk).bimg_info)
                            && (*blk).bimg_len as c_int == BLCKSZ
                        {
                            report_invalid_record!(
                                state,
                                "BKPIMAGE_COMPRESSED set, but block image length %d at %X/%08X",
                                /* (the uint16 is promoted to int) */
                                (*blk).bimg_len as c_int,
                                /* LSN_FORMAT_ARGS(lsn) */
                                (lsn >> 32) as uint32,
                                lsn as uint32
                            );
                            break 'err;
                        }

                        /*
                         * cross-check that bimg_len = BLCKSZ if neither HAS_HOLE is
                         * set nor COMPRESSED().
                         */
                        if ((*blk).bimg_info as c_int & BKPIMAGE_HAS_HOLE) == 0
                            && !BKPIMAGE_COMPRESSED((*blk).bimg_info)
                            && (*blk).bimg_len as c_int != BLCKSZ
                        {
                            report_invalid_record!(
                                state,
                                "neither BKPIMAGE_HAS_HOLE nor BKPIMAGE_COMPRESSED set, but block image length is %d at %X/%08X",
                                /* (the uint16 is promoted to int) */
                                (*blk).bimg_len as c_int,
                                /* LSN_FORMAT_ARGS(lsn) */
                                (lsn >> 32) as uint32,
                                lsn as uint32
                            );
                            break 'err;
                        }
                    }
                    if (fork_flags as c_int & BKPBLOCK_SAME_REL) == 0 {
                        COPY_HEADER_FIELD!(
                            'shortdata_err,
                            ptr,
                            remaining,
                            &raw mut (*blk).rlocator,
                            size_of::<RelFileLocator>()
                        );
                        rlocator = &raw mut (*blk).rlocator;
                    } else {
                        if rlocator.is_null() {
                            report_invalid_record!(
                                state,
                                "BKPBLOCK_SAME_REL set but no previous rel at %X/%08X",
                                /* LSN_FORMAT_ARGS(lsn) */
                                (lsn >> 32) as uint32,
                                lsn as uint32
                            );
                            break 'err;
                        }

                        (*blk).rlocator = *rlocator;
                    }
                    COPY_HEADER_FIELD!(
                        'shortdata_err,
                        ptr,
                        remaining,
                        &raw mut (*blk).blkno,
                        size_of::<BlockNumber>()
                    );
                } else {
                    report_invalid_record!(
                        state,
                        "invalid block_id %u at %X/%08X",
                        /* (the uint8 is promoted to int; %u reads it as unsigned) */
                        block_id as c_uint,
                        /* LSN_FORMAT_ARGS(lsn) */
                        (lsn >> 32) as uint32,
                        lsn as uint32
                    );
                    break 'err;
                }
            }

            if remaining != datatotal {
                break 'shortdata_err;
            }

            /*
             * Ok, we've parsed the fragment headers, and verified that the total
             * length of the payload in the fragments is equal to the amount of data
             * left.  Copy the data of each fragment to contiguous space after the
             * blocks array, inserting alignment padding before the data fragments so
             * they can be cast to struct pointers by REDO routines.
             */
            /* (the int max_block_id + 1 is converted to size_t) */
            out = decoded
                .cast::<c_char>()
                .add(offset_of!(DecodedXLogRecord, blocks))
                .add(size_of::<DecodedBkpBlock>() * ((*decoded).max_block_id + 1) as usize);

            /* block data first */
            block_id = 0;
            while block_id as c_int <= (*decoded).max_block_id {
                let blk: *mut DecodedBkpBlock = decoded_block(decoded, block_id as c_int);

                if !(*blk).in_use {
                    block_id += 1;
                    continue;
                }

                Assert!((*blk).has_image || !(*blk).apply_image);

                if (*blk).has_image {
                    /* no need to align image */
                    (*blk).bkp_image = out;
                    memcpy(
                        out.cast::<c_void>(),
                        ptr.cast::<c_void>(),
                        (*blk).bimg_len as usize,
                    );
                    ptr = ptr.add((*blk).bimg_len as usize);
                    out = out.add((*blk).bimg_len as usize);
                }
                if (*blk).has_data {
                    out = out.map_addr(MAXALIGN);
                    (*blk).data = out;
                    memcpy(
                        (*blk).data.cast::<c_void>(),
                        ptr.cast::<c_void>(),
                        (*blk).data_len as usize,
                    );
                    ptr = ptr.add((*blk).data_len as usize);
                    out = out.add((*blk).data_len as usize);
                }
                block_id += 1;
            }

            /* and finally, the main data */
            if (*decoded).main_data_len > 0 {
                out = out.map_addr(MAXALIGN);
                (*decoded).main_data = out;
                memcpy(
                    (*decoded).main_data.cast::<c_void>(),
                    ptr.cast::<c_void>(),
                    (*decoded).main_data_len as usize,
                );
                ptr = ptr.add((*decoded).main_data_len as usize);
                out = out.add((*decoded).main_data_len as usize);
            }
            let _ = ptr;

            /* Report the actual size we used. */
            /* (the ptrdiff_t is converted to uintptr_t by MAXALIGN) */
            (*decoded).size = MAXALIGN(out.offset_from(decoded.cast::<c_char>()) as usize);
            Assert!(
                DecodeXLogRecordRequiredSpace(rec_field!(record, xl_tot_len) as usize)
                    >= (*decoded).size
            );

            return true;
        }

        /* shortdata_err: */
        report_invalid_record!(
            state,
            "record with invalid length at %X/%08X",
            /* LSN_FORMAT_ARGS(lsn) */
            (lsn >> 32) as uint32,
            lsn as uint32
        );
    }
    /* err: */
    *errormsg = (*state).errormsg_buf;

    false
}

/*
 * Returns information about the block that a block reference refers to.
 *
 * This is like XLogRecGetBlockTagExtended, except that the block reference
 * must exist and there's no access to prefetch_buffer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogRecGetBlockTag(
    record: *mut XLogReaderState,
    block_id: uint8,
    rlocator: *mut RelFileLocator,
    forknum: *mut ForkNumber,
    blknum: *mut BlockNumber,
) {
    pg_func!(XLogRecGetBlockTag);
    if !XLogRecGetBlockTagExtended(record, block_id, rlocator, forknum, blknum, null_mut()) {
        elog!(
            ERROR,
            "could not locate backup block with ID %d in WAL record",
            /* (the uint8 is promoted to int) */
            block_id as c_int
        );
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
    }
}

/*
 * Returns information about the block that a block reference refers to,
 * optionally including the buffer that the block may already be in.
 *
 * If the WAL record contains a block reference with the given ID, *rlocator,
 * *forknum, *blknum and *prefetch_buffer are filled in (if not NULL), and
 * returns true.  Otherwise returns false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogRecGetBlockTagExtended(
    record: *mut XLogReaderState,
    block_id: uint8,
    rlocator: *mut RelFileLocator,
    forknum: *mut ForkNumber,
    blknum: *mut BlockNumber,
    prefetch_buffer: *mut Buffer,
) -> bool {
    let bkpb: *mut DecodedBkpBlock;

    /* (the uint8 is promoted to int) */
    if !XLogRecHasBlockRef(record, block_id as c_int) {
        return false;
    }

    bkpb = decoded_block((*record).record, block_id as c_int);
    if !rlocator.is_null() {
        *rlocator = (*bkpb).rlocator;
    }
    if !forknum.is_null() {
        *forknum = (*bkpb).forknum;
    }
    if !blknum.is_null() {
        *blknum = (*bkpb).blkno;
    }
    if !prefetch_buffer.is_null() {
        *prefetch_buffer = (*bkpb).prefetch_buffer;
    }
    true
}

/*
 * Returns the data associated with a block reference, or NULL if there is
 * no data (e.g. because a full-page image was taken instead). The returned
 * pointer points to a MAXALIGNed buffer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogRecGetBlockData(
    record: *mut XLogReaderState,
    block_id: uint8,
    len: *mut Size,
) -> *mut c_char {
    let bkpb: *mut DecodedBkpBlock;

    /* (the uint8 is promoted to int) */
    if block_id as c_int > (*(*record).record).max_block_id
        || !(*decoded_block((*record).record, block_id as c_int)).in_use
    {
        return null_mut();
    }

    bkpb = decoded_block((*record).record, block_id as c_int);

    if !(*bkpb).has_data {
        if !len.is_null() {
            *len = 0;
        }
        null_mut()
    } else {
        if !len.is_null() {
            *len = (*bkpb).data_len as Size;
        }
        (*bkpb).data
    }
}

/*
 * Restore a full-page image from a backup block attached to an XLOG record.
 *
 * Returns true if a full-page image is restored, and false on failure with
 * an error to be consumed by the caller.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RestoreBlockImage(
    record: *mut XLogReaderState,
    block_id: uint8,
    page: *mut c_char,
) -> bool {
    pg_func!(RestoreBlockImage);
    let bkpb: *mut DecodedBkpBlock;
    let mut ptr: *mut c_char;
    let mut tmp: MaybeUninit<PGAlignedBlock> = MaybeUninit::uninit();

    /* (the uint8 is promoted to int) */
    if block_id as c_int > (*(*record).record).max_block_id
        || !(*decoded_block((*record).record, block_id as c_int)).in_use
    {
        report_invalid_record!(
            record,
            "could not restore image at %X/%08X with invalid block %d specified",
            /* LSN_FORMAT_ARGS(record->ReadRecPtr) */
            ((*record).ReadRecPtr >> 32) as uint32,
            (*record).ReadRecPtr as uint32,
            /* (the uint8 is promoted to int) */
            block_id as c_int
        );
        return false;
    }
    if !(*decoded_block((*record).record, block_id as c_int)).has_image {
        report_invalid_record!(
            record,
            "could not restore image at %X/%08X with invalid state, block %d",
            /* LSN_FORMAT_ARGS(record->ReadRecPtr) */
            ((*record).ReadRecPtr >> 32) as uint32,
            (*record).ReadRecPtr as uint32,
            /* (the uint8 is promoted to int) */
            block_id as c_int
        );
        return false;
    }

    bkpb = decoded_block((*record).record, block_id as c_int);
    ptr = (*bkpb).bkp_image;

    if BKPIMAGE_COMPRESSED((*bkpb).bimg_info) {
        /* If a backup block image is compressed, decompress it */
        let mut decomp_success: bool = true;
        let tmp_data: *mut c_char = tmp.as_mut_ptr().cast::<c_char>(); /* tmp.data */

        if ((*bkpb).bimg_info as c_int & BKPIMAGE_COMPRESS_PGLZ) != 0 {
            /* (the uint16 and the int are converted to the int32 parameters) */
            if pglz_decompress(
                ptr,
                (*bkpb).bimg_len as int32,
                tmp_data,
                BLCKSZ - (*bkpb).hole_length as c_int,
                true,
            ) < 0
            {
                decomp_success = false;
            }
        } else if ((*bkpb).bimg_info as c_int & BKPIMAGE_COMPRESS_LZ4) != 0 {
            #[cfg(USE_LZ4)]
            {
                /* (the uint16 is converted to the int parameter) */
                if LZ4_decompress_safe(
                    ptr,
                    tmp_data,
                    (*bkpb).bimg_len as c_int,
                    BLCKSZ - (*bkpb).hole_length as c_int,
                ) <= 0
                {
                    decomp_success = false;
                }
            }
            #[cfg(not(USE_LZ4))]
            {
                report_invalid_record!(
                    record,
                    "could not restore image at %X/%08X compressed with %s not supported by build, block %d",
                    /* LSN_FORMAT_ARGS(record->ReadRecPtr) */
                    ((*record).ReadRecPtr >> 32) as uint32,
                    (*record).ReadRecPtr as uint32,
                    c"LZ4",
                    /* (the uint8 is promoted to int) */
                    block_id as c_int
                );
                return false;
            }
        } else if ((*bkpb).bimg_info as c_int & BKPIMAGE_COMPRESS_ZSTD) != 0 {
            #[cfg(USE_ZSTD)]
            {
                /* (the int and the uint16 are converted to the size_t parameters) */
                let decomp_result: usize = ZSTD_decompress(
                    tmp_data.cast::<c_void>(),
                    (BLCKSZ - (*bkpb).hole_length as c_int) as usize,
                    ptr.cast::<c_void>(),
                    (*bkpb).bimg_len as usize,
                );

                if ZSTD_isError(decomp_result) != 0 {
                    decomp_success = false;
                }
            }
            #[cfg(not(USE_ZSTD))]
            {
                report_invalid_record!(
                    record,
                    "could not restore image at %X/%08X compressed with %s not supported by build, block %d",
                    /* LSN_FORMAT_ARGS(record->ReadRecPtr) */
                    ((*record).ReadRecPtr >> 32) as uint32,
                    (*record).ReadRecPtr as uint32,
                    c"zstd",
                    /* (the uint8 is promoted to int) */
                    block_id as c_int
                );
                return false;
            }
        } else {
            report_invalid_record!(
                record,
                "could not restore image at %X/%08X compressed with unknown method, block %d",
                /* LSN_FORMAT_ARGS(record->ReadRecPtr) */
                ((*record).ReadRecPtr >> 32) as uint32,
                (*record).ReadRecPtr as uint32,
                /* (the uint8 is promoted to int) */
                block_id as c_int
            );
            return false;
        }

        if !decomp_success {
            report_invalid_record!(
                record,
                "could not decompress image at %X/%08X, block %d",
                /* LSN_FORMAT_ARGS(record->ReadRecPtr) */
                ((*record).ReadRecPtr >> 32) as uint32,
                (*record).ReadRecPtr as uint32,
                /* (the uint8 is promoted to int) */
                block_id as c_int
            );
            return false;
        }

        ptr = tmp_data;
    }

    /* generate page, taking into account hole if necessary */
    if (*bkpb).hole_length == 0 {
        memcpy(page.cast::<c_void>(), ptr.cast::<c_void>(), BLCKSZ as usize);
    } else {
        memcpy(
            page.cast::<c_void>(),
            ptr.cast::<c_void>(),
            (*bkpb).hole_offset as usize,
        );
        /* must zero-fill the hole */
        MemSet(
            page.add((*bkpb).hole_offset as usize),
            0,
            (*bkpb).hole_length as Size,
        );
        /* (the uint16s are promoted to int; the int length is converted to size_t) */
        memcpy(
            page.add(((*bkpb).hole_offset as c_int + (*bkpb).hole_length as c_int) as usize)
                .cast::<c_void>(),
            ptr.add((*bkpb).hole_offset as usize).cast::<c_void>(),
            (BLCKSZ - ((*bkpb).hole_offset as c_int + (*bkpb).hole_length as c_int)) as usize,
        );
    }

    true
}

/*
 * Extract the FullTransactionId from a WAL record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogRecGetFullXid(record: *mut XLogReaderState) -> FullTransactionId {
    pg_func!(XLogRecGetFullXid);
    /*
     * This function is only safe during replay, because it depends on the
     * replay state.  See AdvanceNextFullTransactionIdPastXid() for more.
     */
    Assert!(AmStartupProcess() || !IsUnderPostmaster);

    FullTransactionIdFromAllowableAt((*TransamVariables).nextXid, XLogRecGetXid(record))
}
