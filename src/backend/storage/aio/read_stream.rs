/*-------------------------------------------------------------------------
 *
 * read_stream.rs
 *	  Mechanism for accessing buffered relation data with look-ahead
 *
 * Code that needs to access relation data typically pins blocks one at a
 * time, often in a predictable order that might be sequential or data-driven.
 * Calling the simple ReadBuffer() function for each block is inefficient,
 * because blocks that are not yet in the buffer pool require I/O operations
 * that are small and might stall waiting for storage.  This mechanism looks
 * into the future and calls StartReadBuffers() and WaitReadBuffers() to read
 * neighboring blocks together and ahead of time, with an adaptive look-ahead
 * distance.
 *
 * A user-provided callback generates a stream of block numbers that is used
 * to form reads of up to io_combine_limit, by attempting to merge them with a
 * pending read.  When that isn't possible, the existing pending read is sent
 * to StartReadBuffers() so that a new one can begin to form.
 *
 * The algorithm for controlling the look-ahead distance is based on recent
 * cache / miss history, as well as whether we need to wait for I/O completion
 * after a miss.  When no I/O is necessary, there is no benefit in looking
 * ahead more than one block.  This is the default initial assumption.  When
 * blocks needing I/O are streamed, the combine distance is increased to
 * benefit from I/O combining and the read-ahead distance is increased
 * whenever we need to wait for I/O to try to benefit from increased I/O
 * concurrency. Both are reduced gradually when cached blocks are streamed.
 *
 * The main data structure is a circular queue of buffers of size
 * max_pinned_buffers plus some extra space for technical reasons, ready to be
 * returned by read_stream_next_buffer().  Each buffer also has an optional
 * variable sized object that is passed from the callback to the consumer of
 * buffers.
 *
 * Parallel to the queue of buffers, there is a circular queue of in-progress
 * I/Os that have been started with StartReadBuffers(), and for which
 * WaitReadBuffers() must be called before returning the buffer.
 *
 * For example, if the callback returns block numbers 10, 42, 43, 44, 60 in
 * successive calls, then these data structures might appear as follows:
 *
 *                          buffers buf/data       ios
 *
 *                          +----+  +-----+       +--------+
 *                          |    |  |     |  +----+ 42..44 | <- oldest_io_index
 *                          +----+  +-----+  |    +--------+
 *   oldest_buffer_index -> | 10 |  |  ?  |  | +--+ 60..60 |
 *                          +----+  +-----+  | |  +--------+
 *                          | 42 |  |  ?  |<-+ |  |        | <- next_io_index
 *                          +----+  +-----+    |  +--------+
 *                          | 43 |  |  ?  |    |  |        |
 *                          +----+  +-----+    |  +--------+
 *                          | 44 |  |  ?  |    |  |        |
 *                          +----+  +-----+    |  +--------+
 *                          | 60 |  |  ?  |<---+
 *                          +----+  +-----+
 *     next_buffer_index -> |    |  |     |
 *                          +----+  +-----+
 *
 * In the example, 5 buffers are pinned, and the next buffer to be streamed to
 * the client is block 10.  Block 10 was a hit and has no associated I/O, but
 * the range 42..44 requires an I/O wait before its buffers are returned, as
 * does block 60.
 *
 *
 * Portions Copyright (c) 2024-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/storage/aio/read_stream.rs
 *
 * Ported from read_stream.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(block_range_read_stream_cb(_, _, _));
pg_check_decl!(read_stream_enable_stats(_, _));
pg_check_decl!(read_stream_begin_relation(_, _, _, _, _, _, _));
pg_check_decl!(read_stream_begin_smgr_relation(_, _, _, _, _, _, _, _));
pg_check_decl!(read_stream_next_buffer(_, _));
pg_check_decl!(read_stream_next_block(_, _));
pg_check_decl!(read_stream_pause(_));
pg_check_decl!(read_stream_resume(_));
pg_check_decl!(read_stream_clear_strategy(_));
pg_check_decl!(read_stream_reset(_));
pg_check_decl!(read_stream_end(_));

#[repr(C)]
struct InProgressIO {
    buffer_index: int16,
    op: ReadBuffersOperation,
}

/*
 * State for managing a stream of reads.
 *
 * (struct ReadStream: opaque in storage/read_stream.h, defined here.  The
 * exported functions take pg_sys::ReadStream and convert the pointer on
 * entry.)
 */
#[repr(C)]
struct ReadStream {
    max_ios: int16,
    io_combine_limit: int16,
    ios_in_progress: int16,
    queue_size: int16,
    max_pinned_buffers: int16,
    forwarded_buffers: int16,
    pinned_buffers: int16,

    /*
     * Limit of how far, in blocks, to look-ahead for IO combining and for
     * read-ahead.
     *
     * The limits for read-ahead and combining are handled separately to allow
     * for IO combining even in cases where the I/O subsystem can keep up at a
     * low read-ahead distance, as doing larger IOs is more efficient.
     *
     * Set to 0 when the end of the stream is reached.
     */
    combine_distance: int16,
    readahead_distance: int16,
    distance_decay_holdoff: uint16,
    initialized_buffers: int16,
    resume_readahead_distance: int16,
    resume_combine_distance: int16,
    read_buffers_flags: c_int,
    sync_mode: bool,  /* using io_method=sync */
    batch_mode: bool, /* READ_STREAM_USE_BATCHING */
    advice_enabled: bool,
    temporary: bool,

    /* scan stats counters */
    stats: *mut IOStats,

    /*
     * One-block buffer to support 'ungetting' a block number, to resolve flow
     * control problems when I/Os are split.
     */
    buffered_blocknum: BlockNumber,

    /*
     * The callback that will tell us which block numbers to read, and an
     * opaque pointer that will be pass to it for its own purposes.
     */
    callback: ReadStreamBlockNumberCB,
    callback_private_data: *mut c_void,

    /* Next expected block, for detecting sequential access. */
    seq_blocknum: BlockNumber,
    seq_until_processed: BlockNumber,

    /* The read operation we are currently preparing. */
    pending_read_blocknum: BlockNumber,
    pending_read_nblocks: int16,

    /* Space for buffers and optional per-buffer private data. */
    per_buffer_data_size: usize,
    per_buffer_data: *mut c_void,

    /* Read operations that have been started but not waited for yet. */
    ios: *mut InProgressIO,
    oldest_io_index: int16,
    next_io_index: int16,

    fast_path: bool,

    /* Circular queue of buffers. */
    oldest_buffer_index: int16, /* Next pinned buffer to return */
    next_buffer_index: int16,   /* Index of next buffer to pin */
    buffers: [Buffer; 0],       /* FLEXIBLE_ARRAY_MEMBER */
}

/* The C's layouts (sizeof and offsetof on the C structs, arm64). */
const _: () = assert!(size_of::<InProgressIO>() == 104);
const _: () = assert!(offset_of!(InProgressIO, op) == 8);
const _: () = assert!(size_of::<ReadStream>() == 128);
const _: () = assert!(offset_of!(ReadStream, io_combine_limit) == 2);
const _: () = assert!(offset_of!(ReadStream, ios_in_progress) == 4);
const _: () = assert!(offset_of!(ReadStream, queue_size) == 6);
const _: () = assert!(offset_of!(ReadStream, max_pinned_buffers) == 8);
const _: () = assert!(offset_of!(ReadStream, forwarded_buffers) == 10);
const _: () = assert!(offset_of!(ReadStream, pinned_buffers) == 12);
const _: () = assert!(offset_of!(ReadStream, combine_distance) == 14);
const _: () = assert!(offset_of!(ReadStream, readahead_distance) == 16);
const _: () = assert!(offset_of!(ReadStream, distance_decay_holdoff) == 18);
const _: () = assert!(offset_of!(ReadStream, initialized_buffers) == 20);
const _: () = assert!(offset_of!(ReadStream, resume_readahead_distance) == 22);
const _: () = assert!(offset_of!(ReadStream, resume_combine_distance) == 24);
const _: () = assert!(offset_of!(ReadStream, read_buffers_flags) == 28);
const _: () = assert!(offset_of!(ReadStream, sync_mode) == 32);
const _: () = assert!(offset_of!(ReadStream, batch_mode) == 33);
const _: () = assert!(offset_of!(ReadStream, advice_enabled) == 34);
const _: () = assert!(offset_of!(ReadStream, temporary) == 35);
const _: () = assert!(offset_of!(ReadStream, stats) == 40);
const _: () = assert!(offset_of!(ReadStream, buffered_blocknum) == 48);
const _: () = assert!(offset_of!(ReadStream, callback) == 56);
const _: () = assert!(offset_of!(ReadStream, callback_private_data) == 64);
const _: () = assert!(offset_of!(ReadStream, seq_blocknum) == 72);
const _: () = assert!(offset_of!(ReadStream, seq_until_processed) == 76);
const _: () = assert!(offset_of!(ReadStream, pending_read_blocknum) == 80);
const _: () = assert!(offset_of!(ReadStream, pending_read_nblocks) == 84);
const _: () = assert!(offset_of!(ReadStream, per_buffer_data_size) == 88);
const _: () = assert!(offset_of!(ReadStream, per_buffer_data) == 96);
const _: () = assert!(offset_of!(ReadStream, ios) == 104);
const _: () = assert!(offset_of!(ReadStream, oldest_io_index) == 112);
const _: () = assert!(offset_of!(ReadStream, next_io_index) == 114);
const _: () = assert!(offset_of!(ReadStream, fast_path) == 116);
const _: () = assert!(offset_of!(ReadStream, oldest_buffer_index) == 118);
const _: () = assert!(offset_of!(ReadStream, next_buffer_index) == 120);
const _: () = assert!(offset_of!(ReadStream, buffers) == 124);

/*
 * &stream->buffers[i], &stream->ios[i]: by address, as the C indexes the
 * flexible array and the ios array, without a bounds check.  i is an int:
 * every index the C computes is an int16 or an int.
 */
#[inline(always)]
unsafe fn buffers_at(stream: *mut ReadStream, i: c_int) -> *mut Buffer {
    (&raw mut (*stream).buffers)
        .cast::<Buffer>()
        .offset(i as isize)
}

#[inline(always)]
unsafe fn ios_at(stream: *mut ReadStream, i: c_int) -> *mut InProgressIO {
    (*stream).ios.offset(i as isize)
}

/*
 * Return a pointer to the per-buffer data by index.
 */
#[inline]
unsafe fn get_per_buffer_data(stream: *mut ReadStream, buffer_index: int16) -> *mut c_void {
    /* size_t * int16: the index is converted to size_t */
    return (*stream)
        .per_buffer_data
        .cast::<c_char>()
        .wrapping_add(
            (*stream)
                .per_buffer_data_size
                .wrapping_mul(buffer_index as usize),
        )
        .cast::<c_void>();
}

/*
 * General-use ReadStreamBlockNumberCB for block range scans.  Loops over the
 * blocks [current_blocknum, last_exclusive).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn block_range_read_stream_cb(
    _stream: *mut pg_sys::ReadStream,
    callback_private_data: *mut c_void,
    _per_buffer_data: *mut c_void,
) -> BlockNumber {
    let p: *mut BlockRangeReadStreamPrivate = callback_private_data.cast();

    if (*p).current_blocknum < (*p).last_exclusive {
        /* return p->current_blocknum++; (bounded: < last_exclusive) */
        let blocknum: BlockNumber = (*p).current_blocknum;
        (*p).current_blocknum += 1;
        return blocknum;
    }

    return InvalidBlockNumber;
}

/*
 * Update stream stats with current pinned buffer depth.
 *
 * Called once per buffer returned to the consumer in read_stream_next_buffer().
 * Records the number of pinned buffers at that moment, so we can compute the
 * average look-ahead depth.
 */
#[inline]
unsafe fn read_stream_count_prefetch(stream: *mut ReadStream) {
    let stats: *mut IOStats = (*stream).stats;

    if stats.is_null() {
        return;
    }

    (*stats).prefetch_count = (*stats).prefetch_count.wrapping_add(1);
    /* the int16 is converted to uint64 */
    (*stats).distance_sum = (*stats)
        .distance_sum
        .wrapping_add((*stream).pinned_buffers as uint64);
    if (*stream).pinned_buffers > (*stats).distance_max {
        (*stats).distance_max = (*stream).pinned_buffers;
    }
}

/*
 * Update stream stats about size of I/O requests.
 *
 * We count the number of I/O requests, size of requests (counted in blocks)
 * and number of in-progress I/Os.
 */
#[inline]
unsafe fn read_stream_count_io(stream: *mut ReadStream, nblocks: c_int, in_progress: c_int) {
    let stats: *mut IOStats = (*stream).stats;

    if stats.is_null() {
        return;
    }

    (*stats).io_count = (*stats).io_count.wrapping_add(1);
    /* the ints are converted to uint64 */
    (*stats).io_nblocks = (*stats).io_nblocks.wrapping_add(nblocks as uint64);
    (*stats).io_in_progress = (*stats).io_in_progress.wrapping_add(in_progress as uint64);
}

/*
 * Update stream stats about waits for I/O when consuming buffers.
 *
 * We count the number of I/O waits while pulling buffers out of a stream.
 */
#[inline]
unsafe fn read_stream_count_wait(stream: *mut ReadStream) {
    let stats: *mut IOStats = (*stream).stats;

    if stats.is_null() {
        return;
    }

    (*stats).wait_count = (*stats).wait_count.wrapping_add(1);
}

/*
 * Enable collection of stats into the provided IOStats.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn read_stream_enable_stats(
    stream: *mut pg_sys::ReadStream,
    stats: *mut IOStats,
) {
    let stream: *mut ReadStream = stream.cast();

    (*stream).stats = stats;
    if !(*stream).stats.is_null() {
        (*(*stream).stats).distance_capacity = (*stream).max_pinned_buffers;
    }
}

/*
 * Ask the callback which block it would like us to read next, with a one block
 * buffer in front to allow read_stream_unget_block() to work.
 */
#[inline]
unsafe fn read_stream_get_block(
    stream: *mut ReadStream,
    per_buffer_data: *mut c_void,
) -> BlockNumber {
    let mut blocknum: BlockNumber;

    blocknum = (*stream).buffered_blocknum;
    if blocknum != InvalidBlockNumber {
        (*stream).buffered_blocknum = InvalidBlockNumber;
    } else {
        /*
         * Tell Valgrind that the per-buffer data is undefined.  That replaces
         * the "noaccess" state that was set when the consumer moved past this
         * entry last time around the queue, and should also catch callbacks
         * that fail to initialize data that the buffer consumer later
         * accesses.  On the first go around, it is undefined already.
         */
        VALGRIND_MAKE_MEM_UNDEFINED(per_buffer_data, (*stream).per_buffer_data_size);
        blocknum = (*stream).callback.unwrap_unchecked()(
            stream.cast::<pg_sys::ReadStream>(),
            (*stream).callback_private_data,
            per_buffer_data,
        );
    }

    return blocknum;
}

/*
 * In order to deal with buffer shortages and I/O limits after short reads, we
 * sometimes need to defer handling of a block we've already consumed from the
 * registered callback until later.
 */
#[inline]
unsafe fn read_stream_unget_block(stream: *mut ReadStream, blocknum: BlockNumber) {
    /* We shouldn't ever unget more than one block. */
    Assert!((*stream).buffered_blocknum == InvalidBlockNumber);
    Assert!(blocknum != InvalidBlockNumber);
    (*stream).buffered_blocknum = blocknum;
}

/*
 * Start as much of the current pending read as we can.  If we have to split it
 * because of the per-backend buffer limit, or the buffer manager decides to
 * split it, then the pending read is adjusted to hold the remaining portion.
 *
 * We can always start a read of at least size one if we have no progress yet.
 * Otherwise it's possible that we can't start a read at all because of a lack
 * of buffers, and then false is returned.  Buffer shortages also reduce the
 * distance to a level that prevents look-ahead until buffers are released.
 */
unsafe fn read_stream_start_pending_read(stream: *mut ReadStream) -> bool {
    let need_wait: bool;
    let requested_nblocks: c_int;
    let mut nblocks: c_int;
    let mut flags: c_int;
    let mut forwarded: c_int;
    let io_index: int16;
    let overflow: int16;
    let mut buffer_index: int16;
    let mut buffer_limit: c_int;

    /* This should only be called with a pending read. */
    Assert!((*stream).pending_read_nblocks > 0);
    Assert!((*stream).pending_read_nblocks <= (*stream).io_combine_limit);

    /* We had better not exceed the per-stream buffer limit with this read. */
    Assert!(
        (*stream).pinned_buffers as c_int + (*stream).pending_read_nblocks as c_int
            <= (*stream).max_pinned_buffers as c_int
    );

    /* #ifdef USE_ASSERT_CHECKING */
    if ASSERT_CHECKING {
        /* We had better not be overwriting an existing pinned buffer. */
        if (*stream).pinned_buffers > 0 {
            Assert!((*stream).next_buffer_index != (*stream).oldest_buffer_index);
        } else {
            Assert!((*stream).next_buffer_index == (*stream).oldest_buffer_index);
        }

        /*
         * Pinned buffers forwarded by a preceding StartReadBuffers() call that
         * had to split the operation should match the leading blocks of this
         * following StartReadBuffers() call.
         */
        Assert!((*stream).forwarded_buffers <= (*stream).pending_read_nblocks);
        let mut i: c_int = 0;
        while i < (*stream).forwarded_buffers as c_int {
            Assert!(
                BufferGetBlockNumber(*buffers_at(
                    stream,
                    (*stream).next_buffer_index as c_int + i
                )) == (*stream)
                    .pending_read_blocknum
                    .wrapping_add(i as BlockNumber)
            );
            i += 1;
        }

        /*
         * Check that we've cleared the queue/overflow entries corresponding to
         * the rest of the blocks covered by this read, unless it's the first go
         * around and we haven't even initialized them yet.
         */
        let mut i: c_int = (*stream).forwarded_buffers as c_int;
        while i < (*stream).pending_read_nblocks as c_int {
            Assert!(
                (*stream).next_buffer_index as c_int + i >= (*stream).initialized_buffers as c_int
                    || *buffers_at(stream, (*stream).next_buffer_index as c_int + i)
                        == InvalidBuffer
            );
            i += 1;
        }
    }
    /* #endif */

    /* Do we need to issue read-ahead advice? */
    flags = (*stream).read_buffers_flags;
    if (*stream).advice_enabled {
        if (*stream).pending_read_blocknum == (*stream).seq_blocknum {
            /*
             * Sequential:  Issue advice until the preadv() calls have caught
             * up with the first advice issued for this sequential region, and
             * then stay out of the way of the kernel's own read-ahead.
             */
            if (*stream).seq_until_processed != InvalidBlockNumber {
                flags |= READ_BUFFERS_ISSUE_ADVICE;
            }
        } else {
            /*
             * Random jump:  Note the starting location of a new potential
             * sequential region and start issuing advice.  Skip it this time
             * if the preadv() follows immediately, eg first block in stream.
             */
            (*stream).seq_until_processed = (*stream).pending_read_blocknum;
            if (*stream).pinned_buffers > 0 {
                flags |= READ_BUFFERS_ISSUE_ADVICE;
            }
        }
    }

    /*
     * How many more buffers is this backend allowed?
     *
     * Forwarded buffers are already pinned and map to the leading blocks of
     * the pending read (the remaining portion of an earlier short read that
     * we're about to continue).  They are not counted in pinned_buffers, but
     * they are counted as pins already held by this backend according to the
     * buffer manager, so they must be added to the limit it grants us.
     */
    /* Min(uint32, int): in uint32, converted to the int buffer_limit */
    if (*stream).temporary {
        buffer_limit = Min(GetAdditionalLocalPinLimit(), PG_INT16_MAX as uint32) as c_int;
    } else {
        buffer_limit = Min(GetAdditionalPinLimit(), PG_INT16_MAX as uint32) as c_int;
    }
    Assert!((*stream).forwarded_buffers <= (*stream).pending_read_nblocks);

    /* Bounded: both are at most PG_INT16_MAX */
    buffer_limit += (*stream).forwarded_buffers as c_int;
    buffer_limit = Min(buffer_limit, PG_INT16_MAX);

    if buffer_limit == 0 && (*stream).pinned_buffers == 0 {
        buffer_limit = 1; /* guarantee progress */
    }

    /* Does the per-backend limit affect this read? */
    nblocks = (*stream).pending_read_nblocks as c_int;
    if buffer_limit < nblocks {
        let new_distance: int16;

        /* Shrink distance: no more look-ahead until buffers are released. */
        /* an int, converted to the int16 new_distance */
        new_distance = ((*stream).pinned_buffers as c_int).wrapping_add(buffer_limit) as int16;
        if (*stream).readahead_distance > new_distance {
            (*stream).readahead_distance = new_distance;
        }

        /* Unless we have nothing to give the consumer, stop here. */
        if (*stream).pinned_buffers > 0 {
            return false;
        }

        /* A short read is required to make progress. */
        nblocks = buffer_limit;
    }

    /*
     * We say how many blocks we want to read, but it may be smaller on return
     * if the buffer manager decides to shorten the read.  Initialize buffers
     * to InvalidBuffer (= not a forwarded buffer) as input on first use only,
     * and keep the original nblocks number so we can check for forwarded
     * buffers as output, below.
     */
    buffer_index = (*stream).next_buffer_index;
    io_index = (*stream).next_io_index;
    /* int16 < int16 + int: compared in int */
    while ((*stream).initialized_buffers as c_int) < buffer_index as c_int + nblocks {
        /* stream->buffers[stream->initialized_buffers++] = InvalidBuffer; */
        let i: int16 = (*stream).initialized_buffers;
        (*stream).initialized_buffers += 1;
        *buffers_at(stream, i as c_int) = InvalidBuffer;
    }
    requested_nblocks = nblocks;
    need_wait = StartReadBuffers(
        &raw mut (*ios_at(stream, io_index as c_int)).op,
        buffers_at(stream, buffer_index as c_int),
        (*stream).pending_read_blocknum,
        &raw mut nblocks,
        flags,
    );
    /* int16 += int: in int, converted back to int16 */
    (*stream).pinned_buffers = ((*stream).pinned_buffers as c_int).wrapping_add(nblocks) as int16;

    /* Remember whether we need to wait before returning this buffer. */
    if !need_wait {
        /*
         * If there currently is no IO in progress, and we have not needed to
         * issue IO recently, decay the look-ahead distance.  We detect if we
         * had to issue IO recently by having a decay holdoff that's set to
         * the max look-ahead distance whenever we need to do IO.  This is
         * important to ensure we eventually reach a high enough distance to
         * perform IO asynchronously when starting out with a small look-ahead
         * distance.
         */
        if (*stream).ios_in_progress == 0 {
            if (*stream).distance_decay_holdoff > 0 {
                (*stream).distance_decay_holdoff -= 1;
            } else {
                if (*stream).readahead_distance > 1 {
                    (*stream).readahead_distance -= 1;
                }

                /*
                 * For now we reduce the IO combine distance after
                 * sufficiently many buffer hits. There is no clear
                 * performance argument for doing so, but at the moment we
                 * need to do so to make the entrance into fast_path work
                 * correctly: We require combine_distance == 1 to enter
                 * fast-path, as without that condition we would wrongly
                 * re-enter fast-path when readahead_distance == 1 and
                 * pinned_buffers == 1, as we would not yet have prepared
                 * another IO in that situation.
                 */
                if (*stream).combine_distance > 1 {
                    (*stream).combine_distance -= 1;
                }
            }
        }
    } else {
        /*
         * Remember to call WaitReadBuffers() before returning head buffer.
         * Look-ahead distance will be adjusted after waiting.
         */
        (*ios_at(stream, io_index as c_int)).buffer_index = buffer_index;
        /* if (++stream->next_io_index == stream->max_ios) (bounded: < max_ios) */
        (*stream).next_io_index += 1;
        if (*stream).next_io_index == (*stream).max_ios {
            (*stream).next_io_index = 0;
        }
        Assert!((*stream).ios_in_progress < (*stream).max_ios);
        (*stream).ios_in_progress += 1;
        /* uint32 + int: in uint32 */
        (*stream).seq_blocknum = (*stream)
            .pending_read_blocknum
            .wrapping_add(nblocks as BlockNumber);

        /* update I/O stats */
        read_stream_count_io(stream, nblocks, (*stream).ios_in_progress as c_int);
    }

    /*
     * How many pins were acquired but forwarded to the next call?  These need
     * to be passed to the next StartReadBuffers() call by leaving them
     * exactly where they are in the queue, or released if the stream ends
     * early.  We need the number for accounting purposes, since they are not
     * counted in stream->pinned_buffers but we already hold them.
     */
    forwarded = 0;
    while nblocks + forwarded < requested_nblocks
        && *buffers_at(stream, buffer_index as c_int + nblocks + forwarded) != InvalidBuffer
    {
        forwarded += 1;
    }
    /* the int is converted to the int16 field */
    (*stream).forwarded_buffers = forwarded as int16;

    /*
     * We gave a contiguous range of buffer space to StartReadBuffers(), but
     * we want it to wrap around at queue_size.  Copy overflowing buffers to
     * the front of the array where they'll be consumed, but also leave a copy
     * in the overflow zone which the I/O operation has a pointer to (it needs
     * a contiguous array).  Both copies will be cleared when the buffers are
     * handed to the consumer.
     */
    /* an int, converted to the int16 overflow */
    overflow =
        (buffer_index as c_int + nblocks + forwarded - (*stream).queue_size as c_int) as int16;
    if overflow > 0 {
        Assert!(overflow < (*stream).queue_size); /* can't overlap */
        /* sizeof(stream->buffers[0]) * overflow: overflow is converted to size_t */
        memcpy(
            buffers_at(stream, 0).cast::<c_void>(),
            buffers_at(stream, (*stream).queue_size as c_int).cast::<c_void>(),
            size_of::<Buffer>().wrapping_mul(overflow as usize),
        );
    }

    /* Compute location of start of next read, without using % operator. */
    /* int16 += int: in int, converted back to int16 */
    buffer_index = (buffer_index as c_int + nblocks) as int16;
    if buffer_index >= (*stream).queue_size {
        /* int16 -= int16: in int, converted back to int16 */
        buffer_index = (buffer_index as c_int - (*stream).queue_size as c_int) as int16;
    }
    Assert!(buffer_index >= 0 && buffer_index < (*stream).queue_size);
    (*stream).next_buffer_index = buffer_index;

    /* Adjust the pending read to cover the remaining portion, if any. */
    (*stream).pending_read_blocknum = (*stream)
        .pending_read_blocknum
        .wrapping_add(nblocks as BlockNumber);
    /* int16 -= int: in int, converted back to int16 (bounded: nblocks <= it) */
    (*stream).pending_read_nblocks = ((*stream).pending_read_nblocks as c_int - nblocks) as int16;

    return true;
}

/*
 * Should we continue to perform look ahead?  Looking ahead may allow us to
 * make the pending IO larger via IO combining or to issue more read-ahead.
 */
#[inline]
unsafe fn read_stream_should_look_ahead(stream: *mut ReadStream) -> bool {
    /* If the callback has signaled end-of-stream, we're done */
    if (*stream).readahead_distance == 0 {
        return false;
    }

    /* never start more IOs than our cap */
    if (*stream).ios_in_progress >= (*stream).max_ios {
        return false;
    }

    /*
     * Allow looking further ahead if we are in the process of building a
     * larger IO, the IO is not yet big enough, and we don't yet have IO in
     * flight.
     *
     * We do so to allow building larger reads when readahead_distance is
     * small (e.g. because the I/O subsystem is keeping up or
     * effective_io_concurrency is small). That's a useful goal because larger
     * reads are more CPU efficient than smaller reads, even if the system is
     * not IO bound.
     *
     * The reason we do *not* do so when we already have a read prepared (i.e.
     * why we check for pinned_buffers == 0) is once we are actually reading
     * ahead, we don't need it:
     *
     * - We won't issue unnecessarily small reads as
     * read_stream_should_issue_now() will return false until the IO is
     * suitably sized. The issuance of the pending read will be delayed until
     * enough buffers have been consumed.
     *
     * - If we are not reading ahead aggressively enough, future
     * WaitReadBuffers() calls will return true, leading to readahead_distance
     * being increased. After that more full-sized IOs can be issued.
     *
     * Furthermore, if we did not have the pinned_buffers == 0 condition, we
     * might end up issuing I/O more aggressively than we need.
     *
     * Note that a return of true here can lead to exceeding the read-ahead
     * limit, but we won't exceed the buffer pin limit (because pinned_buffers
     * == 0 and combine_distance is capped by max_pinned_buffers).
     */
    if (*stream).pending_read_nblocks > 0
        && (*stream).pinned_buffers == 0
        && (*stream).pending_read_nblocks < (*stream).combine_distance
    {
        return true;
    }

    /*
     * Don't start more read-ahead if that'd put us over the distance limit
     * for doing read-ahead. As stream->readahead_distance is capped by
     * max_pinned_buffers, this prevents us from looking ahead so far that it
     * would put us over the pin limit.
     */
    if (*stream).pinned_buffers as c_int + (*stream).pending_read_nblocks as c_int
        >= (*stream).readahead_distance as c_int
    {
        return false;
    }

    return true;
}

/*
 * We don't start the pending read just because we've hit the distance limit,
 * preferring to give it another chance to grow to full io_combine_limit size
 * once more buffers have been consumed.  But this is not desirable in all
 * situations - see below.
 */
#[inline]
unsafe fn read_stream_should_issue_now(stream: *mut ReadStream) -> bool {
    let pending_read_nblocks: int16 = (*stream).pending_read_nblocks;

    /* there is no pending IO that could be issued */
    if pending_read_nblocks == 0 {
        return false;
    }

    /* never start more IOs than our cap */
    if (*stream).ios_in_progress >= (*stream).max_ios {
        return false;
    }

    /*
     * If the callback has signaled end-of-stream, start the pending read
     * immediately. There is no further potential for IO combining.
     */
    if (*stream).readahead_distance == 0 {
        return true;
    }

    /*
     * If we've already reached combine_distance, there's no chance of growing
     * the read further.
     */
    if pending_read_nblocks >= (*stream).combine_distance {
        return true;
    }

    /*
     * If we currently have no reads in flight or prepared, issue the IO once
     * we are not looking ahead further. This ensures there's always at least
     * one IO prepared.
     */
    if (*stream).pinned_buffers == 0 && !read_stream_should_look_ahead(stream) {
        return true;
    }

    return false;
}

unsafe fn read_stream_look_ahead(stream: *mut ReadStream) {
    /*
     * Allow amortizing the cost of submitting IO over multiple IOs. This
     * requires that we don't do any operations that could lead to a deadlock
     * with staged-but-unsubmitted IO. The callback needs to opt-in to being
     * careful.
     */
    if (*stream).batch_mode {
        pgaio_enter_batchmode();
    }

    while read_stream_should_look_ahead(stream) {
        let blocknum: BlockNumber;
        let mut buffer_index: int16;
        let per_buffer_data: *mut c_void;

        if read_stream_should_issue_now(stream) {
            read_stream_start_pending_read(stream);
            continue;
        }

        /*
         * See which block the callback wants next in the stream.  We need to
         * compute the index of the Nth block of the pending read including
         * wrap-around, but we don't want to use the expensive % operator.
         */
        /* int16 + int16: in int, converted to the int16 buffer_index */
        buffer_index = ((*stream).next_buffer_index as c_int
            + (*stream).pending_read_nblocks as c_int) as int16;
        if buffer_index >= (*stream).queue_size {
            /* int16 -= int16: in int, converted back to int16 */
            buffer_index = (buffer_index as c_int - (*stream).queue_size as c_int) as int16;
        }
        Assert!(buffer_index >= 0 && buffer_index < (*stream).queue_size);
        per_buffer_data = get_per_buffer_data(stream, buffer_index);
        blocknum = read_stream_get_block(stream, per_buffer_data);
        if blocknum == InvalidBlockNumber {
            /* End of stream. */
            (*stream).readahead_distance = 0;
            (*stream).combine_distance = 0;
            break;
        }

        /* Can we merge it with the pending read? */
        /* uint32 + int16: the int16 is converted to uint32 */
        if (*stream).pending_read_nblocks > 0
            && (*stream)
                .pending_read_blocknum
                .wrapping_add((*stream).pending_read_nblocks as BlockNumber)
                == blocknum
        {
            /* Bounded: at most io_combine_limit, an int16 */
            (*stream).pending_read_nblocks += 1;
            continue;
        }

        /* We have to start the pending read before we can build another. */
        /* read_stream_start_pending_read() lowers pending_read_nblocks */
        #[allow(clippy::while_immutable_condition)]
        while (*stream).pending_read_nblocks > 0 {
            if !read_stream_start_pending_read(stream)
                || (*stream).ios_in_progress == (*stream).max_ios
            {
                /* We've hit the buffer or I/O limit.  Rewind and stop here. */
                read_stream_unget_block(stream, blocknum);
                if (*stream).batch_mode {
                    pgaio_exit_batchmode();
                }
                return;
            }
        }

        /* This is the start of a new pending read. */
        (*stream).pending_read_blocknum = blocknum;
        (*stream).pending_read_nblocks = 1;
    }

    /*
     * Check if the pending read should be issued now, or if we should give it
     * another chance to grow to the full size.
     *
     * Note that the pending read can exceed the distance goal, if the latter
     * was reduced after hitting the per-backend buffer limit.
     */
    if read_stream_should_issue_now(stream) {
        read_stream_start_pending_read(stream);
    }

    /*
     * There should always be something pinned when we leave this function,
     * whether started by this call or not, unless we've hit the end of the
     * stream.  In the worst case we can always make progress one buffer at a
     * time.
     */
    Assert!((*stream).pinned_buffers > 0 || (*stream).readahead_distance == 0);

    if (*stream).batch_mode {
        pgaio_exit_batchmode();
    }
}

/*
 * Create a new read stream object that can be used to perform the equivalent
 * of a series of ReadBuffer() calls for one fork of one relation.
 * Internally, it generates larger vectored reads where possible by looking
 * ahead.  The callback should return block numbers or InvalidBlockNumber to
 * signal end-of-stream, and if per_buffer_data_size is non-zero, it may also
 * write extra data for each block into the space provided to it.  It will
 * also receive callback_private_data for its own purposes.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn read_stream_begin_impl(
    flags: c_int,
    strategy: BufferAccessStrategy,
    rel: Relation,
    smgr: SMgrRelation,
    persistence: c_char,
    forknum: ForkNumber,
    callback: ReadStreamBlockNumberCB,
    callback_private_data: *mut c_void,
    per_buffer_data_size: usize,
) -> *mut ReadStream {
    pg_func!(read_stream_begin_impl);
    let stream: *mut ReadStream;
    let mut size: usize;
    let queue_size: int16;
    let queue_overflow: int16;
    let mut max_ios: c_int;
    let strategy_pin_limit: c_int;
    let mut max_pinned_buffers: uint32;
    let max_possible_buffer_limit: uint32;
    let tablespace_id: Oid;

    /*
     * Reject attempts to read non-local temporary relations; we would be
     * likely to get wrong data since we have no visibility into the owning
     * session's local buffers.
     */
    if !rel.is_null() && RELATION_IS_OTHER_TEMP(rel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot access temporary tables of other sessions")
        );
    }

    /*
     * Decide how many I/Os we will allow to run at the same time.  This
     * number also affects how far we look ahead for opportunities to start
     * more I/Os.
     */
    tablespace_id = (*smgr).smgr_rlocator.locator.spcOid;
    if !OidIsValid(MyDatabaseId)
        || (!rel.is_null() && IsCatalogRelation(rel))
        || IsCatalogRelationOid((*smgr).smgr_rlocator.locator.relNumber)
    {
        /*
         * Avoid circularity while trying to look up tablespace settings or
         * before spccache.c is ready.
         */
        max_ios = effective_io_concurrency;
    } else if (flags & READ_STREAM_MAINTENANCE) != 0 {
        max_ios = get_tablespace_maintenance_io_concurrency(tablespace_id);
    } else {
        max_ios = get_tablespace_io_concurrency(tablespace_id);
    }

    /* Cap to INT16_MAX to avoid overflowing below */
    max_ios = Min(max_ios, PG_INT16_MAX);

    /*
     * If starting a multi-block I/O near the end of the queue, we might
     * temporarily need extra space for overflowing buffers before they are
     * moved to regular circular position.  This is the maximum extra space we
     * could need.
     */
    /* an int, converted to the int16 queue_overflow */
    queue_overflow = io_combine_limit.wrapping_sub(1) as int16;

    /*
     * Choose the maximum number of buffers we're prepared to pin.  We try to
     * pin fewer if we can, though.  We add one so that we can make progress
     * even if max_ios is set to 0 (see also further down).  For max_ios > 0,
     * this also allows an extra full I/O's worth of buffers: after an I/O
     * finishes we don't want to have to wait for its buffers to be consumed
     * before starting a new one.
     *
     * Be careful not to allow int16 to overflow.  That is possible with the
     * current GUC range limits, so this is an artificial limit of ~32k
     * buffers and we'd need to adjust the types to exceed that.  We also have
     * to allow for the spare entry and the overflow space.
     */
    /* an int, converted to the uint32 max_pinned_buffers */
    max_pinned_buffers = max_ios.wrapping_add(1).wrapping_mul(io_combine_limit) as uint32;
    /* Min(uint32, int): the int is converted to uint32 */
    max_pinned_buffers = Min(
        max_pinned_buffers,
        (PG_INT16_MAX - queue_overflow as c_int - 1) as uint32,
    );

    /* Give the strategy a chance to limit the number of buffers we pin. */
    strategy_pin_limit = GetAccessStrategyPinLimit(strategy);
    /* Min(int, uint32): the int is converted to uint32 */
    max_pinned_buffers = Min(strategy_pin_limit as uint32, max_pinned_buffers);

    /*
     * Also limit our queue to the maximum number of pins we could ever be
     * allowed to acquire according to the buffer manager.  We may not really
     * be able to use them all due to other pins held by this backend, but
     * we'll check that later in read_stream_start_pending_read().
     */
    if SmgrIsTemp(smgr) {
        max_possible_buffer_limit = GetLocalPinLimit();
    } else {
        max_possible_buffer_limit = GetPinLimit();
    }
    max_pinned_buffers = Min(max_pinned_buffers, max_possible_buffer_limit);

    /*
     * The limit might be zero on a system configured with too few buffers for
     * the number of connections.  We need at least one to make progress.
     */
    /* Max(int, uint32): the 1 is converted to uint32 */
    max_pinned_buffers = Max(1 as uint32, max_pinned_buffers);

    /*
     * We need one extra entry for buffers and per-buffer data, because users
     * of per-buffer data have access to the object until the next call to
     * read_stream_next_buffer(), so we need a gap between the head and tail
     * of the queue so that we don't clobber it.
     */
    /* a uint32, converted to the int16 queue_size */
    queue_size = max_pinned_buffers.wrapping_add(1) as int16;

    /*
     * Allocate the object, the buffers, the ios and per_buffer_data space in
     * one big chunk.  Though we have queue_size buffers, we want to be able
     * to assume that all the buffers for a single read are contiguous (i.e.
     * don't wrap around halfway through), so we allow temporary overflows of
     * up to the maximum possible overflow size.
     */
    size = offset_of!(ReadStream, buffers);
    /* queue_size + queue_overflow is an int, converted to size_t */
    size = size.wrapping_add(
        size_of::<Buffer>().wrapping_mul((queue_size as c_int + queue_overflow as c_int) as usize),
    );
    /* Max(1, max_ios) is an int, converted to size_t */
    size = size.wrapping_add(size_of::<InProgressIO>().wrapping_mul(Max(1, max_ios) as usize));
    /* size_t * int16: queue_size is converted to size_t */
    size = size.wrapping_add(per_buffer_data_size.wrapping_mul(queue_size as usize));
    size = size.wrapping_add((MAXIMUM_ALIGNOF * 2) as usize);
    stream = palloc(size).cast::<ReadStream>();
    memset(stream.cast::<c_void>(), 0, offset_of!(ReadStream, buffers));
    (*stream).ios =
        MAXALIGN(buffers_at(stream, queue_size as c_int + queue_overflow as c_int) as usize)
            as *mut InProgressIO;
    if per_buffer_data_size > 0 {
        (*stream).per_buffer_data =
            MAXALIGN(ios_at(stream, Max(1, max_ios)) as usize) as *mut c_void;
    }

    (*stream).sync_mode = io_method == IOMETHOD_SYNC as c_int;
    (*stream).batch_mode = (flags & READ_STREAM_USE_BATCHING) != 0;

    /* #ifdef USE_PREFETCH */
    #[cfg(USE_PREFETCH)]
    {
        /*
         * Read-ahead advice simulating asynchronous I/O with synchronous calls.
         * Issue advice only if AIO is not used, direct I/O isn't enabled, the
         * caller hasn't promised sequential access (overriding our detection
         * heuristics), and max_ios hasn't been set to zero.
         */
        if (*stream).sync_mode
            && (io_direct_flags & IO_DIRECT_DATA) == 0
            && (flags & READ_STREAM_SEQUENTIAL) == 0
            && max_ios > 0
        {
            (*stream).advice_enabled = true;
        }
    }
    /* #endif */

    /*
     * Setting max_ios to zero disables AIO and advice-based pseudo AIO, but
     * we still need to allocate space to combine and run one I/O.  Bump it up
     * to one, and remember to ask for synchronous I/O only.
     */
    if max_ios == 0 {
        max_ios = 1;
        (*stream).read_buffers_flags = READ_BUFFERS_SYNCHRONOUSLY;
    }

    /*
     * Capture stable values for these two GUC-derived numbers for the
     * lifetime of this stream, so we don't have to worry about the GUCs
     * changing underneath us beyond this point.
     */
    /* the ints are converted to the int16 fields */
    (*stream).max_ios = max_ios as int16;
    (*stream).io_combine_limit = io_combine_limit as int16;

    (*stream).per_buffer_data_size = per_buffer_data_size;
    /* the uint32 is converted to the int16 field */
    (*stream).max_pinned_buffers = max_pinned_buffers as int16;
    (*stream).queue_size = queue_size;
    (*stream).callback = callback;
    (*stream).callback_private_data = callback_private_data;
    (*stream).buffered_blocknum = InvalidBlockNumber;
    (*stream).seq_blocknum = InvalidBlockNumber;
    (*stream).seq_until_processed = InvalidBlockNumber;
    (*stream).temporary = SmgrIsTemp(smgr);
    (*stream).distance_decay_holdoff = 0;

    /*
     * Skip the initial ramp-up phase if the caller says we're going to be
     * reading the whole relation.  This way we start out assuming we'll be
     * doing full io_combine_limit sized reads.
     */
    if (flags & READ_STREAM_FULL) != 0 {
        /*
         * Min(uint32, int16): the int16 is converted to uint32; the result is
         * converted to the int16 field.
         */
        (*stream).readahead_distance =
            Min(max_pinned_buffers, (*stream).io_combine_limit as uint32) as int16;
        (*stream).combine_distance =
            Min(max_pinned_buffers, (*stream).io_combine_limit as uint32) as int16;
    } else {
        (*stream).readahead_distance = 1;
        (*stream).combine_distance = 1;
    }
    (*stream).resume_readahead_distance = (*stream).readahead_distance;
    (*stream).resume_combine_distance = (*stream).combine_distance;

    /*
     * Since we always access the same relation, we can initialize parts of
     * the ReadBuffersOperation objects and leave them that way, to avoid
     * wasting CPU cycles writing to them for each read.
     */
    /*
     * PERF: stream->ios is read once, not once per store: the stores could
     * alias it as far as the compiler knows (19.0's compiler knows they do
     * not, from their types).  The stores are the same.
     */
    let ios: *mut InProgressIO = (*stream).ios;
    let mut i: c_int = 0;
    while i < max_ios {
        let io: *mut InProgressIO = ios.offset(i as isize);

        (*io).op.rel = rel;
        (*io).op.smgr = smgr;
        (*io).op.persistence = persistence;
        (*io).op.forknum = forknum;
        (*io).op.strategy = strategy;
        i += 1;
    }

    return stream;
}

/*
 * Create a new read stream for reading a relation.
 * See read_stream_begin_impl() for the detailed explanation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn read_stream_begin_relation(
    flags: c_int,
    strategy: BufferAccessStrategy,
    rel: Relation,
    forknum: ForkNumber,
    callback: ReadStreamBlockNumberCB,
    callback_private_data: *mut c_void,
    per_buffer_data_size: usize,
) -> *mut pg_sys::ReadStream {
    return read_stream_begin_impl(
        flags,
        strategy,
        rel,
        RelationGetSmgr(rel),
        (*(*rel).rd_rel).relpersistence,
        forknum,
        callback,
        callback_private_data,
        per_buffer_data_size,
    )
    .cast::<pg_sys::ReadStream>();
}

/*
 * Create a new read stream for reading a SMgr relation.
 * See read_stream_begin_impl() for the detailed explanation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn read_stream_begin_smgr_relation(
    flags: c_int,
    strategy: BufferAccessStrategy,
    smgr: SMgrRelation,
    smgr_persistence: c_char,
    forknum: ForkNumber,
    callback: ReadStreamBlockNumberCB,
    callback_private_data: *mut c_void,
    per_buffer_data_size: usize,
) -> *mut pg_sys::ReadStream {
    return read_stream_begin_impl(
        flags,
        strategy,
        null_mut(),
        smgr,
        smgr_persistence,
        forknum,
        callback,
        callback_private_data,
        per_buffer_data_size,
    )
    .cast::<pg_sys::ReadStream>();
}

/*
 * Pull one pinned buffer out of a stream.  Each call returns successive
 * blocks in the order specified by the callback.  If per_buffer_data_size was
 * set to a non-zero size, *per_buffer_data receives a pointer to the extra
 * per-buffer data that the callback had a chance to populate, which remains
 * valid until the next call to read_stream_next_buffer().  When the stream
 * runs out of data, InvalidBuffer is returned.  The caller may decide to end
 * the stream early at any time by calling read_stream_end().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn read_stream_next_buffer(
    stream: *mut pg_sys::ReadStream,
    per_buffer_data: *mut *mut c_void,
) -> Buffer {
    let stream: *mut ReadStream = stream.cast();
    let buffer: Buffer;
    let oldest_buffer_index: int16;

    /* #ifndef READ_STREAM_DISABLE_FAST_PATH */
    #[cfg(not(READ_STREAM_DISABLE_FAST_PATH))]
    {
        /*
         * A fast path for all-cached scans.  This is the same as the usual
         * algorithm, but it is specialized for no I/O and no per-buffer data, so
         * we can skip the queue management code, stay in the same buffer slot and
         * use singular StartReadBuffer().
         */
        /* likely(): a hint only */
        if (*stream).fast_path {
            let next_blocknum: BlockNumber;
            let buffer: Buffer;
            let oldest_buffer_index: int16;

            /* Fast path assumptions. */
            Assert!((*stream).ios_in_progress == 0);
            Assert!((*stream).forwarded_buffers == 0);
            Assert!((*stream).pinned_buffers == 1);
            Assert!((*stream).readahead_distance == 1);
            Assert!((*stream).combine_distance == 1);
            Assert!((*stream).pending_read_nblocks == 0);
            Assert!((*stream).per_buffer_data_size == 0);
            Assert!((*stream).initialized_buffers > (*stream).oldest_buffer_index);

            /* We're going to return the buffer we pinned last time. */
            oldest_buffer_index = (*stream).oldest_buffer_index;
            /* (oldest_buffer_index + 1) % stream->queue_size: in int */
            Assert!(
                (oldest_buffer_index as c_int + 1) % (*stream).queue_size as c_int
                    == (*stream).next_buffer_index as c_int
            );
            buffer = *buffers_at(stream, oldest_buffer_index as c_int);
            Assert!(buffer != InvalidBuffer);

            /* Choose the next block to pin. */
            next_blocknum = read_stream_get_block(stream, null_mut());

            /* likely(): a hint only */
            if next_blocknum != InvalidBlockNumber {
                let mut flags: c_int = (*stream).read_buffers_flags;

                if (*stream).advice_enabled {
                    flags |= READ_BUFFERS_ISSUE_ADVICE;
                }

                /*
                 * While in fast-path, execute any IO that we might encounter
                 * synchronously. Because we are, right now, only looking one
                 * block ahead, dispatching any occasional IO to workers would
                 * have the overhead of dispatching to workers, without any
                 * realistic chance of the IO completing before we need it. We
                 * will switch to non-synchronous IO after this.
                 *
                 * Arguably we should do so only for worker, as there's far less
                 * dispatch overhead with io_uring. However, tests so far have not
                 * shown a clear downside and additional io_method awareness here
                 * seems not great from an abstraction POV.
                 */
                flags |= READ_BUFFERS_SYNCHRONOUSLY;

                /*
                 * Pin a buffer for the next call.  Same buffer entry, and
                 * arbitrary I/O entry (they're all free).  We don't have to
                 * adjust pinned_buffers because we're transferring one to caller
                 * but pinning one more.
                 *
                 * In the fast path we don't need to check the pin limit.  We're
                 * always allowed at least one pin so that progress can be made,
                 * and that's all we need here.  Although two pins are momentarily
                 * held at the same time, the model used here is that the stream
                 * holds only one, and the other now belongs to the caller.
                 */
                /* likely(): a hint only */
                if !StartReadBuffer(
                    &raw mut (*ios_at(stream, 0)).op,
                    buffers_at(stream, oldest_buffer_index as c_int),
                    next_blocknum,
                    flags,
                ) {
                    /* Fast return. */
                    read_stream_count_prefetch(stream);
                    return buffer;
                }

                /* Next call must wait for I/O for the newly pinned buffer. */
                (*stream).oldest_io_index = 0;
                (*stream).next_io_index = if (*stream).max_ios > 1 { 1 } else { 0 };
                (*stream).ios_in_progress = 1;
                (*ios_at(stream, 0)).buffer_index = oldest_buffer_index;
                (*stream).seq_blocknum = next_blocknum.wrapping_add(1);

                /*
                 * XXX: It might be worth triggering additional read-ahead here,
                 * to avoid having to effectively do another synchronous IO for
                 * the next block (if it were also a miss).
                 */

                /* update I/O stats */
                read_stream_count_io(stream, 1, (*stream).ios_in_progress as c_int);

                /* update prefetch distance */
                read_stream_count_prefetch(stream);
            } else {
                /* No more blocks, end of stream. */
                (*stream).readahead_distance = 0;
                (*stream).combine_distance = 0;
                (*stream).oldest_buffer_index = (*stream).next_buffer_index;
                (*stream).pinned_buffers = 0;
                *buffers_at(stream, oldest_buffer_index as c_int) = InvalidBuffer;
            }

            (*stream).fast_path = false;
            return buffer;
        }
    }
    /* #endif */

    /* unlikely(): a hint only */
    if (*stream).pinned_buffers == 0 {
        Assert!((*stream).oldest_buffer_index == (*stream).next_buffer_index);

        /* End of stream reached?  */
        if (*stream).readahead_distance == 0 {
            return InvalidBuffer;
        }

        /*
         * The usual order of operations is that we look ahead at the bottom
         * of this function after potentially finishing an I/O and making
         * space for more, but if we're just starting up we'll need to crank
         * the handle to get started.
         */
        read_stream_look_ahead(stream);

        /* End of stream reached? */
        if (*stream).pinned_buffers == 0 {
            Assert!((*stream).readahead_distance == 0);
            return InvalidBuffer;
        }
    }

    /* Grab the oldest pinned buffer and associated per-buffer data. */
    Assert!((*stream).pinned_buffers > 0);
    oldest_buffer_index = (*stream).oldest_buffer_index;
    Assert!(oldest_buffer_index >= 0 && oldest_buffer_index < (*stream).queue_size);
    buffer = *buffers_at(stream, oldest_buffer_index as c_int);
    if !per_buffer_data.is_null() {
        *per_buffer_data = get_per_buffer_data(stream, oldest_buffer_index);
    }

    Assert!(BufferIsValid(buffer));

    /* Do we have to wait for an associated I/O first? */
    if (*stream).ios_in_progress > 0
        && (*ios_at(stream, (*stream).oldest_io_index as c_int)).buffer_index == oldest_buffer_index
    {
        let io_index: int16 = (*stream).oldest_io_index;
        let mut needed_wait: bool;

        /* Sanity check that we still agree on the buffers. */
        Assert!(
            (*ios_at(stream, io_index as c_int)).op.buffers
                == buffers_at(stream, oldest_buffer_index as c_int)
        );

        needed_wait = WaitReadBuffers(&raw mut (*ios_at(stream, io_index as c_int)).op);

        Assert!((*stream).ios_in_progress > 0);
        (*stream).ios_in_progress -= 1;
        /* if (++stream->oldest_io_index == stream->max_ios) (bounded: < max_ios) */
        (*stream).oldest_io_index += 1;
        if (*stream).oldest_io_index == (*stream).max_ios {
            (*stream).oldest_io_index = 0;
        }

        /*
         * If the IO was executed synchronously, we will never see
         * WaitReadBuffers() block. Treat it as if it did block. This is
         * particularly crucial when effective_io_concurrency=0 is used, as
         * all IO will be synchronous.  Without treating synchronous IO as
         * having waited, we'd never allow the distance to get large enough to
         * allow for IO combining, resulting in bad performance.
         */
        /* the uint16 flags are promoted to int */
        if ((*ios_at(stream, io_index as c_int)).op.flags as c_int & READ_BUFFERS_SYNCHRONOUSLY)
            != 0
        {
            needed_wait = true;
        }

        /* Count it as a wait if we need to wait for IO */
        if needed_wait {
            read_stream_count_wait(stream);
        }

        /*
         * Have the read-ahead distance ramp up rapidly after we needed to
         * wait for IO. We only increase the read-ahead-distance when we
         * needed to wait, to avoid increasing the distance further than
         * necessary, as looking ahead too far can be costly, both due to the
         * cost of unnecessarily pinning many buffers and due to doing IOs
         * that may never be consumed if the stream is ended/reset before
         * completion.
         *
         * If we did not need to wait, the current distance was evidently
         * sufficient.
         *
         * NB: Must not increase the distance if we already reached the end of
         * the stream, as stream->readahead_distance == 0 is used to keep
         * track of having reached the end.
         */
        if (*stream).readahead_distance > 0 && needed_wait {
            /* wider temporary value, due to overflow risk */
            let mut readahead_distance: int32;

            /* int16 * 2 is an int: cannot overflow */
            readahead_distance = (*stream).readahead_distance as int32 * 2;
            readahead_distance = Min(readahead_distance, (*stream).max_pinned_buffers as int32);
            /* the int32 is converted to the int16 field */
            (*stream).readahead_distance = readahead_distance as int16;
        }

        /*
         * As we needed IO, prevent distances from being reduced within our
         * maximum look-ahead window. This avoids collapsing distances too
         * quickly in workloads where most of the required blocks are cached,
         * but where the remaining IOs are a sufficient enough factor to cause
         * a substantial slowdown if executed synchronously.
         *
         * There are valid arguments for preventing decay for max_ios or for
         * max_pinned_buffers.  But the argument for max_pinned_buffers seems
         * clearer - if we can't see any misses within the maximum look-ahead
         * distance, we can't do any useful read-ahead.
         */
        /* the int16 is converted to the uint16 field */
        (*stream).distance_decay_holdoff = (*stream).max_pinned_buffers as uint16;

        /*
         * Whether we needed to wait or not, allow for more IO combining if we
         * needed to do IO. The reason to do so independent of needing to wait
         * is that when the data is resident in the kernel page cache, IO
         * combining reduces the syscall / dispatch overhead, making it
         * worthwhile regardless of needing to wait.
         *
         * It is also important with io_uring as it will never signal the need
         * to wait for reads if all the data is in the page cache. There are
         * heuristics to deal with that in method_io_uring.c, but they only
         * work when the IO gets large enough.
         */
        if (*stream).combine_distance > 0 && (*stream).combine_distance < (*stream).io_combine_limit
        {
            /* wider temporary value, due to overflow risk */
            let mut combine_distance: int32;

            /* int16 * 2 is an int: cannot overflow */
            combine_distance = (*stream).combine_distance as int32 * 2;
            combine_distance = Min(combine_distance, (*stream).io_combine_limit as int32);
            combine_distance = Min(combine_distance, (*stream).max_pinned_buffers as int32);
            /* the int32 is converted to the int16 field */
            (*stream).combine_distance = combine_distance as int16;
        }

        /*
         * If we've reached the first block of a sequential region we're
         * issuing advice for, cancel that until the next jump.  The kernel
         * will see the sequential preadv() pattern starting here.
         */
        if (*stream).advice_enabled
            && (*ios_at(stream, io_index as c_int)).op.blocknum == (*stream).seq_until_processed
        {
            (*stream).seq_until_processed = InvalidBlockNumber;
        }
    }

    /*
     * We must zap this queue entry, or else it would appear as a forwarded
     * buffer.  If it's potentially in the overflow zone (ie from a
     * multi-block I/O that wrapped around the queue), also zap the copy.
     */
    *buffers_at(stream, oldest_buffer_index as c_int) = InvalidBuffer;
    /* int16 < int16 - 1: in int */
    if (oldest_buffer_index as c_int) < (*stream).io_combine_limit as c_int - 1 {
        *buffers_at(
            stream,
            (*stream).queue_size as c_int + oldest_buffer_index as c_int,
        ) = InvalidBuffer;
    }

    /* #if defined(CLOBBER_FREED_MEMORY) || defined(USE_VALGRIND) */
    #[cfg(any(CLOBBER_FREED_MEMORY, USE_VALGRIND))]
    {
        /*
         * The caller will get access to the per-buffer data, until the next call.
         * We wipe the one before, which is never occupied because queue_size
         * allowed one extra element.  This will hopefully trip up client code
         * that is holding a dangling pointer to it.
         */
        if !(*stream).per_buffer_data.is_null() {
            let per_buffer_data: *mut c_void;

            /* an int, converted to the int16 parameter */
            per_buffer_data = get_per_buffer_data(
                stream,
                (if oldest_buffer_index == 0 {
                    (*stream).queue_size as c_int - 1
                } else {
                    oldest_buffer_index as c_int - 1
                }) as int16,
            );

            /* #if defined(CLOBBER_FREED_MEMORY) */
            #[cfg(CLOBBER_FREED_MEMORY)]
            {
                /* This also tells Valgrind the memory is "noaccess". */
                wipe_mem(per_buffer_data, (*stream).per_buffer_data_size);
            }
            /* #elif defined(USE_VALGRIND) */
            #[cfg(all(not(CLOBBER_FREED_MEMORY), USE_VALGRIND))]
            {
                /* Tell it ourselves. */
                VALGRIND_MAKE_MEM_NOACCESS(per_buffer_data, (*stream).per_buffer_data_size);
            }
        }
    }
    /* #endif */

    read_stream_count_prefetch(stream);

    /* Pin transferred to caller. */
    Assert!((*stream).pinned_buffers > 0);
    (*stream).pinned_buffers -= 1;

    /* Advance oldest buffer, with wrap-around. */
    /* bounded: < queue_size before the increment */
    (*stream).oldest_buffer_index += 1;
    if (*stream).oldest_buffer_index == (*stream).queue_size {
        (*stream).oldest_buffer_index = 0;
    }

    /* Prepare for the next call. */
    read_stream_look_ahead(stream);

    /* #ifndef READ_STREAM_DISABLE_FAST_PATH */
    #[cfg(not(READ_STREAM_DISABLE_FAST_PATH))]
    {
        /* See if we can take the fast path for all-cached scans next time. */
        if (*stream).ios_in_progress == 0
            && (*stream).forwarded_buffers == 0
            && (*stream).pinned_buffers == 1
            && (*stream).readahead_distance == 1
            && (*stream).combine_distance == 1
            && (*stream).pending_read_nblocks == 0
            && (*stream).per_buffer_data_size == 0
        {
            /*
             * The fast path spins on one buffer entry repeatedly instead of
             * rotating through the whole queue and clearing the entries behind
             * it.  If the buffer it starts with happened to be forwarded between
             * StartReadBuffers() calls and also wrapped around the circular queue
             * partway through, then a copy also exists in the overflow zone, and
             * it won't clear it out as the regular path would.  Do that now, so
             * it doesn't need code for that.
             */
            if ((*stream).oldest_buffer_index as c_int) < (*stream).io_combine_limit as c_int - 1 {
                *buffers_at(
                    stream,
                    (*stream).queue_size as c_int + (*stream).oldest_buffer_index as c_int,
                ) = InvalidBuffer;
            }

            (*stream).fast_path = true;
        }
    }
    /* #endif */

    return buffer;
}

/*
 * Transitional support for code that would like to perform or skip reads
 * itself, without using the stream.  Returns, and consumes, the next block
 * number that would be read by the stream's look-ahead algorithm, or
 * InvalidBlockNumber if the end of the stream is reached.  Also reports the
 * strategy that would be used to read it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn read_stream_next_block(
    stream: *mut pg_sys::ReadStream,
    strategy: *mut BufferAccessStrategy,
) -> BlockNumber {
    let stream: *mut ReadStream = stream.cast();

    *strategy = (*ios_at(stream, 0)).op.strategy;
    return read_stream_get_block(stream, null_mut());
}

/*
 * Temporarily stop consuming block numbers from the block number callback.
 * If called inside the block number callback, its return value should be
 * returned by the callback.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn read_stream_pause(stream: *mut pg_sys::ReadStream) -> BlockNumber {
    let stream: *mut ReadStream = stream.cast();

    (*stream).resume_readahead_distance = (*stream).readahead_distance;
    (*stream).resume_combine_distance = (*stream).combine_distance;
    (*stream).readahead_distance = 0;
    (*stream).combine_distance = 0;
    return InvalidBlockNumber;
}

/*
 * Resume looking ahead after the block number callback reported
 * end-of-stream. This is useful for streams of self-referential blocks, after
 * a buffer needed to be consumed and examined to find more block numbers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn read_stream_resume(stream: *mut pg_sys::ReadStream) {
    let stream: *mut ReadStream = stream.cast();

    (*stream).readahead_distance = (*stream).resume_readahead_distance;
    (*stream).combine_distance = (*stream).resume_combine_distance;
}

/*
 * Stop using a buffer access strategy for reads from this stream.
 *
 * This clears the strategy for all of the stream's ReadBuffersOperations,
 * including those with in-progress IOs. The completion of an IO whose
 * strategy was cleared while it was in flight may have a small amount of its
 * read time attributed to IOCONTEXT_NORMAL instead of the strategy's
 * IOContext, because WaitReadBuffers() derives the IOContext from the (now
 * cleared) strategy. This is bounded by the stream's look-ahead window and
 * happens at most once, when the strategy is first cleared, so it is not worth
 * the complexity of preserving the original IOContext for those IOs.
 *
 * Note that the caller is responsible for freeing the strategy's memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn read_stream_clear_strategy(stream: *mut pg_sys::ReadStream) {
    let stream: *mut ReadStream = stream.cast();

    let mut i: c_int = 0;
    while i < (*stream).max_ios as c_int {
        (*ios_at(stream, i)).op.strategy = null_mut();
        i += 1;
    }
}

/*
 * Reset a read stream by releasing any queued up buffers, allowing the stream
 * to be used again for different blocks.  This can be used to clear an
 * end-of-stream condition and start again, or to throw away blocks that were
 * speculatively read and read some different blocks instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn read_stream_reset(stream: *mut pg_sys::ReadStream) {
    let stream: *mut ReadStream = stream.cast();
    let mut index: int16;
    let mut buffer: Buffer;

    /* Stop looking ahead. */
    (*stream).readahead_distance = 0;
    (*stream).combine_distance = 0;

    /* Forget buffered block number and fast path state. */
    (*stream).buffered_blocknum = InvalidBlockNumber;
    (*stream).fast_path = false;

    /* Unpin anything that wasn't consumed. */
    loop {
        buffer = read_stream_next_buffer(stream.cast::<pg_sys::ReadStream>(), null_mut());
        if buffer == InvalidBuffer {
            break;
        }
        ReleaseBuffer(buffer);
    }

    /* Unpin any unused forwarded buffers. */
    index = (*stream).next_buffer_index;
    while index < (*stream).initialized_buffers && {
        buffer = *buffers_at(stream, index as c_int);
        buffer != InvalidBuffer
    } {
        Assert!((*stream).forwarded_buffers > 0);
        (*stream).forwarded_buffers -= 1;
        ReleaseBuffer(buffer);

        *buffers_at(stream, index as c_int) = InvalidBuffer;
        /* int16 < int16 - 1: in int */
        if (index as c_int) < (*stream).io_combine_limit as c_int - 1 {
            *buffers_at(stream, (*stream).queue_size as c_int + index as c_int) = InvalidBuffer;
        }

        /* if (++index == stream->queue_size) (bounded: < queue_size) */
        index += 1;
        if index == (*stream).queue_size {
            index = 0;
        }
    }

    Assert!((*stream).forwarded_buffers == 0);
    Assert!((*stream).pinned_buffers == 0);
    Assert!((*stream).ios_in_progress == 0);

    /* Start off assuming data is cached. */
    (*stream).readahead_distance = 1;
    (*stream).combine_distance = 1;
    (*stream).resume_readahead_distance = (*stream).readahead_distance;
    (*stream).resume_combine_distance = (*stream).combine_distance;
    (*stream).distance_decay_holdoff = 0;
}

/*
 * Release and free a read stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn read_stream_end(stream: *mut pg_sys::ReadStream) {
    read_stream_reset(stream);
    pfree(stream.cast::<c_void>());
}
