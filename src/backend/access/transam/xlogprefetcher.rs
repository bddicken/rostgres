/*-------------------------------------------------------------------------
 *
 * xlogprefetcher.rs
 *		Prefetching support for recovery.
 *
 * Portions Copyright (c) 2022-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *		src/backend/access/transam/xlogprefetcher.rs
 *
 * Ported from xlogprefetcher.c.
 *
 * This module provides a drop-in replacement for an XLogReader that tries to
 * minimize I/O stalls by looking ahead in the WAL.  If blocks that will be
 * accessed in the near future are not already in the buffer pool, it initiates
 * I/Os that might complete before the caller eventually needs the data.  When
 * referenced blocks are found in the buffer pool already, the buffer is
 * recorded in the decoded record so that XLogReadBufferForRedo() can try to
 * avoid a second buffer mapping table lookup.
 *
 * Currently, only the main fork is considered for prefetching.  Currently,
 * prefetching is only effective on systems where PrefetchBuffer() does
 * something useful (mainly Linux).
 *
 * Port notes.
 *
 * USE_PREFETCH (pg_config_manual.h where posix_fadvise() exists, and
 * port/darwin.h on macOS) is the cfg of the same name; both forms of each
 * #ifdef are here.  XLOGPREFETCHER_DEBUG_LEVEL is a developer-only symbol
 * whose #define the C leaves commented out (it would be LOG); its blocks
 * are under the cfg of that name, at the level LOG.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, align_of, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(XLogPrefetchResetStats());
pg_check_decl!(XLogPrefetchReconfigure());
pg_check_decl!(XLogPrefetcherAllocate(_));
pg_check_decl!(XLogPrefetcherFree(_));
pg_check_decl!(XLogPrefetcherGetReader(_));
pg_check_decl!(XLogPrefetcherComputeStats(_));
pg_check_decl!(pg_stat_get_recovery_prefetch(_));
pg_check_decl!(XLogPrefetcherBeginRead(_, _));
pg_check_decl!(XLogPrefetcherReadRecord(_, _));
pg_check_decl!(check_recovery_prefetch(_, _, _));
pg_check_decl!(assign_recovery_prefetch(_, _));

/*
 * Every time we process this much WAL, we'll update the values in
 * pg_stat_recovery_prefetch.
 */
/* #define XLOGPREFETCHER_STATS_DISTANCE BLCKSZ: an int */
const XLOGPREFETCHER_STATS_DISTANCE: c_int = BLCKSZ;

/*
 * To detect repeated access to the same block and skip useless extra system
 * calls, we remember a small window of recently prefetched blocks.
 */
const XLOGPREFETCHER_SEQ_WINDOW_SIZE: c_int = 4;

/*
 * When maintenance_io_concurrency is not saturated, we're prepared to look
 * ahead up to N times that number of block references.
 */
const XLOGPREFETCHER_DISTANCE_MULTIPLIER: c_int = 4;

/* Define to log internal debugging messages. */
/* #define XLOGPREFETCHER_DEBUG_LEVEL LOG */

/* GUCs */
#[unsafe(no_mangle)]
pub static mut recovery_prefetch: c_int = RECOVERY_PREFETCH_TRY as c_int;

/* recovery_prefetch has the type access/xlogprefetcher.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::recovery_prefetch,
            &raw mut recovery_prefetch,
        ];
    }
};

/*
 * #define RecoveryPrefetchEnabled() \
 *		(recovery_prefetch != RECOVERY_PREFETCH_OFF && \
 *		 maintenance_io_concurrency > 0)
 */
#[cfg(USE_PREFETCH)]
#[inline(always)]
unsafe fn RecoveryPrefetchEnabled() -> bool {
    recovery_prefetch != RECOVERY_PREFETCH_OFF as c_int && maintenance_io_concurrency > 0
}
/* #define RecoveryPrefetchEnabled() false */
#[cfg(not(USE_PREFETCH))]
#[inline(always)]
unsafe fn RecoveryPrefetchEnabled() -> bool {
    false
}

static mut XLogPrefetchReconfigureCount: c_int = 0;

/* <stdint.h>'s uintptr_t, which bindgen gives as usize */
#[allow(non_camel_case_types)]
type uintptr_t = usize;

/*
 * Enum used to report whether an IO should be started.
 */
type LsnReadQueueNextStatus = c_uint;
const LRQ_NEXT_NO_IO: LsnReadQueueNextStatus = 0;
const LRQ_NEXT_IO: LsnReadQueueNextStatus = 1;
const LRQ_NEXT_AGAIN: LsnReadQueueNextStatus = 2;

/*
 * Type of callback that can decide which block to prefetch next.  For now
 * there is only one.
 */
type LsnReadQueueNextFun = Option<
    unsafe extern "C" fn(lrq_private: uintptr_t, lsn: *mut XLogRecPtr) -> LsnReadQueueNextStatus,
>;

/* the element type of LsnReadQueue's queue, an anonymous struct in the C */
#[repr(C)]
struct LsnReadQueueEntry {
    io: bool,
    lsn: XLogRecPtr,
}

/*
 * A simple circular queue of LSNs, using to control the number of
 * (potentially) inflight IOs.  This stands in for a later more general IO
 * control mechanism, which is why it has the apparently unnecessary
 * indirection through a function pointer.
 */
#[repr(C)]
struct LsnReadQueue {
    next: LsnReadQueueNextFun,
    lrq_private: uintptr_t,
    max_inflight: uint32,
    inflight: uint32,
    completed: uint32,
    head: uint32,
    tail: uint32,
    size: uint32,
    queue: [LsnReadQueueEntry; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

/* the layouts of the C's structs (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<LsnReadQueueEntry>() == 16);
const _: () = assert!(offset_of!(LsnReadQueueEntry, io) == 0);
const _: () = assert!(offset_of!(LsnReadQueueEntry, lsn) == 8);
const _: () = assert!(size_of::<LsnReadQueue>() == 40);
const _: () = assert!(align_of::<LsnReadQueue>() == 8);
const _: () = assert!(offset_of!(LsnReadQueue, next) == 0);
const _: () = assert!(offset_of!(LsnReadQueue, lrq_private) == 8);
const _: () = assert!(offset_of!(LsnReadQueue, max_inflight) == 16);
const _: () = assert!(offset_of!(LsnReadQueue, inflight) == 20);
const _: () = assert!(offset_of!(LsnReadQueue, completed) == 24);
const _: () = assert!(offset_of!(LsnReadQueue, head) == 28);
const _: () = assert!(offset_of!(LsnReadQueue, tail) == 32);
const _: () = assert!(offset_of!(LsnReadQueue, size) == 36);
const _: () = assert!(offset_of!(LsnReadQueue, queue) == 40);

/* &lrq->queue[i] */
#[inline(always)]
unsafe fn lrq_queue(lrq: *mut LsnReadQueue, i: uint32) -> *mut LsnReadQueueEntry {
    (&raw mut (*lrq).queue)
        .cast::<LsnReadQueueEntry>()
        .add(i as usize)
}

/*
 * A prefetcher.  This is a mechanism that wraps an XLogReader, prefetching
 * blocks that will be soon be referenced, to try to avoid IO stalls.
 */
#[repr(C)]
struct XLogPrefetcher {
    /* WAL reader and current reading state. */
    reader: *mut XLogReaderState,
    record: *mut DecodedXLogRecord,
    next_block_id: c_int,

    /* When to publish stats. */
    next_stats_shm_lsn: XLogRecPtr,

    /* Book-keeping to avoid accessing blocks that don't exist yet. */
    filter_table: *mut HTAB,
    filter_queue: dlist_head,

    /* Book-keeping to avoid repeat prefetches. */
    recent_rlocator: [RelFileLocator; XLOGPREFETCHER_SEQ_WINDOW_SIZE as usize],
    recent_block: [BlockNumber; XLOGPREFETCHER_SEQ_WINDOW_SIZE as usize],
    recent_idx: c_int,

    /* Book-keeping to disable prefetching temporarily. */
    no_readahead_until: XLogRecPtr,

    /* IO depth manager. */
    streaming_read: *mut LsnReadQueue,

    begin_ptr: XLogRecPtr,

    reconfigure_count: c_int,
}

const _: () = assert!(size_of::<XLogPrefetcher>() == 160);
const _: () = assert!(align_of::<XLogPrefetcher>() == 8);
const _: () = assert!(offset_of!(XLogPrefetcher, reader) == 0);
const _: () = assert!(offset_of!(XLogPrefetcher, record) == 8);
const _: () = assert!(offset_of!(XLogPrefetcher, next_block_id) == 16);
const _: () = assert!(offset_of!(XLogPrefetcher, next_stats_shm_lsn) == 24);
const _: () = assert!(offset_of!(XLogPrefetcher, filter_table) == 32);
const _: () = assert!(offset_of!(XLogPrefetcher, filter_queue) == 40);
const _: () = assert!(offset_of!(XLogPrefetcher, recent_rlocator) == 56);
const _: () = assert!(offset_of!(XLogPrefetcher, recent_block) == 104);
const _: () = assert!(offset_of!(XLogPrefetcher, recent_idx) == 120);
const _: () = assert!(offset_of!(XLogPrefetcher, no_readahead_until) == 128);
const _: () = assert!(offset_of!(XLogPrefetcher, streaming_read) == 136);
const _: () = assert!(offset_of!(XLogPrefetcher, begin_ptr) == 144);
const _: () = assert!(offset_of!(XLogPrefetcher, reconfigure_count) == 152);

/* &prefetcher->recent_rlocator[i] */
#[inline(always)]
unsafe fn recent_rlocator_at(prefetcher: *mut XLogPrefetcher, i: c_int) -> *mut RelFileLocator {
    (&raw mut (*prefetcher).recent_rlocator)
        .cast::<RelFileLocator>()
        .offset(i as isize)
}

/* &prefetcher->recent_block[i] */
#[inline(always)]
unsafe fn recent_block_at(prefetcher: *mut XLogPrefetcher, i: c_int) -> *mut BlockNumber {
    (&raw mut (*prefetcher).recent_block)
        .cast::<BlockNumber>()
        .offset(i as isize)
}

/*
 * A temporary filter used to track block ranges that haven't been created
 * yet, whole relations that haven't been created yet, and whole relations
 * that (we assume) have already been dropped, or will be created by bulk WAL
 * operators.
 */
#[repr(C)]
struct XLogPrefetcherFilter {
    rlocator: RelFileLocator,
    filter_until_replayed: XLogRecPtr,
    filter_from_block: BlockNumber,
    link: dlist_node,
}

const _: () = assert!(size_of::<XLogPrefetcherFilter>() == 48);
const _: () = assert!(align_of::<XLogPrefetcherFilter>() == 8);
const _: () = assert!(offset_of!(XLogPrefetcherFilter, rlocator) == 0);
const _: () = assert!(offset_of!(XLogPrefetcherFilter, filter_until_replayed) == 16);
const _: () = assert!(offset_of!(XLogPrefetcherFilter, filter_from_block) == 24);
const _: () = assert!(offset_of!(XLogPrefetcherFilter, link) == 32);

/*
 * Counters exposed in shared memory for pg_stat_recovery_prefetch.
 */
#[repr(C)]
struct XLogPrefetchStats {
    reset_time: pg_atomic_uint64, /* Time of last reset. */
    prefetch: pg_atomic_uint64,   /* Prefetches initiated. */
    hit: pg_atomic_uint64,        /* Blocks already in cache. */
    skip_init: pg_atomic_uint64,  /* Zero-inited blocks skipped. */
    skip_new: pg_atomic_uint64,   /* New/missing blocks filtered. */
    skip_fpw: pg_atomic_uint64,   /* FPWs skipped. */
    skip_rep: pg_atomic_uint64,   /* Repeat accesses skipped. */

    /* Dynamic values */
    wal_distance: c_int,   /* Number of WAL bytes ahead. */
    block_distance: c_int, /* Number of block references ahead. */
    io_depth: c_int,       /* Number of I/Os in progress. */
}

const _: () = assert!(size_of::<XLogPrefetchStats>() == 72);
const _: () = assert!(align_of::<XLogPrefetchStats>() == 8);
const _: () = assert!(offset_of!(XLogPrefetchStats, reset_time) == 0);
const _: () = assert!(offset_of!(XLogPrefetchStats, skip_rep) == 48);
const _: () = assert!(offset_of!(XLogPrefetchStats, wal_distance) == 56);
const _: () = assert!(offset_of!(XLogPrefetchStats, block_distance) == 60);
const _: () = assert!(offset_of!(XLogPrefetchStats, io_depth) == 64);

/*
 * static inline void XLogPrefetcherAddFilter(XLogPrefetcher *prefetcher,
 *										   RelFileLocator rlocator,
 *										   BlockNumber blockno,
 *										   XLogRecPtr lsn);
 * static inline bool XLogPrefetcherIsFiltered(XLogPrefetcher *prefetcher,
 *											RelFileLocator rlocator,
 *											BlockNumber blockno);
 * static inline void XLogPrefetcherCompleteFilters(XLogPrefetcher *prefetcher,
 *												 XLogRecPtr replaying_lsn);
 * static LsnReadQueueNextStatus XLogPrefetcherNextBlock(uintptr_t pgsr_private,
 *													  XLogRecPtr *lsn);
 */

static mut SharedStats: *mut XLogPrefetchStats = null_mut();

/*
 * static void XLogPrefetchShmemRequest(void *arg);
 * static void XLogPrefetchShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static XLogPrefetchShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(XLogPrefetchShmemRequest),
    init_fn: Some(XLogPrefetchShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* XLogPrefetchShmemCallbacks has the type access/xlogprefetcher.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::XLogPrefetchShmemCallbacks,
            &raw const XLogPrefetchShmemCallbacks,
        ];
    }
};

#[inline(always)]
unsafe fn lrq_alloc(
    max_distance: uint32,
    max_inflight: uint32,
    lrq_private: uintptr_t,
    next: LsnReadQueueNextFun,
) -> *mut LsnReadQueue {
    let lrq: *mut LsnReadQueue;
    let size: uint32;

    Assert!(max_distance >= max_inflight);

    size = max_distance.wrapping_add(1); /* full ring buffer has a gap */
    /* (offsetof + sizeof * uint32: the uint32 is converted to size_t) */
    lrq = palloc(
        offset_of!(LsnReadQueue, queue)
            .wrapping_add(size_of::<LsnReadQueueEntry>().wrapping_mul(size as Size)),
    )
    .cast::<LsnReadQueue>();
    (*lrq).lrq_private = lrq_private;
    (*lrq).max_inflight = max_inflight;
    (*lrq).size = size;
    (*lrq).next = next;
    (*lrq).head = 0;
    (*lrq).tail = 0;
    (*lrq).inflight = 0;
    (*lrq).completed = 0;

    lrq
}

#[inline(always)]
unsafe fn lrq_free(lrq: *mut LsnReadQueue) {
    pfree(lrq.cast::<c_void>());
}

#[inline(always)]
unsafe fn lrq_inflight(lrq: *mut LsnReadQueue) -> uint32 {
    (*lrq).inflight
}

#[inline(always)]
unsafe fn lrq_completed(lrq: *mut LsnReadQueue) -> uint32 {
    (*lrq).completed
}

#[inline(always)]
unsafe fn lrq_prefetch(lrq: *mut LsnReadQueue) {
    /* Try to start as many IOs as we can within our limits. */
    while (*lrq).inflight < (*lrq).max_inflight
        && (*lrq).inflight.wrapping_add((*lrq).completed) < (*lrq).size.wrapping_sub(1)
    {
        /* (size is max_distance + 1, at least 2) */
        Assert!(((*lrq).head.wrapping_add(1) % (*lrq).size) != (*lrq).tail);
        match (*lrq).next.unwrap_unchecked()(
            (*lrq).lrq_private,
            &raw mut (*lrq_queue(lrq, (*lrq).head)).lsn,
        ) {
            LRQ_NEXT_AGAIN => {
                return;
            }
            LRQ_NEXT_IO => {
                (*lrq_queue(lrq, (*lrq).head)).io = true;
                (*lrq).inflight = (*lrq).inflight.wrapping_add(1);
            }
            LRQ_NEXT_NO_IO => {
                (*lrq_queue(lrq, (*lrq).head)).io = false;
                (*lrq).completed = (*lrq).completed.wrapping_add(1);
            }
            /* (the callback returns one of the three; the C has no default) */
            _ => {}
        }
        (*lrq).head = (*lrq).head.wrapping_add(1);
        if (*lrq).head == (*lrq).size {
            (*lrq).head = 0;
        }
    }
}

#[inline(always)]
unsafe fn lrq_complete_lsn(lrq: *mut LsnReadQueue, lsn: XLogRecPtr) {
    /*
     * We know that LSNs before 'lsn' have been replayed, so we can now assume
     * that any IOs that were started before then have finished.
     */
    while (*lrq).tail != (*lrq).head && (*lrq_queue(lrq, (*lrq).tail)).lsn < lsn {
        if (*lrq_queue(lrq, (*lrq).tail)).io {
            (*lrq).inflight = (*lrq).inflight.wrapping_sub(1);
        } else {
            (*lrq).completed = (*lrq).completed.wrapping_sub(1);
        }
        (*lrq).tail = (*lrq).tail.wrapping_add(1);
        if (*lrq).tail == (*lrq).size {
            (*lrq).tail = 0;
        }
    }
    if RecoveryPrefetchEnabled() {
        lrq_prefetch(lrq);
    }
}

unsafe extern "C" fn XLogPrefetchShmemRequest(_arg: *mut c_void) {
    ShmemRequestStruct!(
        name: c"XLogPrefetchStats".as_ptr(),
        size: size_of::<XLogPrefetchStats>() as isize,
        ptr: (&raw mut SharedStats).cast::<*mut c_void>(),
    );
}

unsafe extern "C" fn XLogPrefetchShmemInit(_arg: *mut c_void) {
    /* (the TimestampTz is converted to the uint64 parameter) */
    pg_atomic_init_u64(
        &raw mut (*SharedStats).reset_time,
        GetCurrentTimestamp() as uint64,
    );
    pg_atomic_init_u64(&raw mut (*SharedStats).prefetch, 0);
    pg_atomic_init_u64(&raw mut (*SharedStats).hit, 0);
    pg_atomic_init_u64(&raw mut (*SharedStats).skip_init, 0);
    pg_atomic_init_u64(&raw mut (*SharedStats).skip_new, 0);
    pg_atomic_init_u64(&raw mut (*SharedStats).skip_fpw, 0);
    pg_atomic_init_u64(&raw mut (*SharedStats).skip_rep, 0);
}

/*
 * Reset all counters to zero.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogPrefetchResetStats() {
    /* (the TimestampTz is converted to the uint64 parameter) */
    pg_atomic_write_u64(
        &raw mut (*SharedStats).reset_time,
        GetCurrentTimestamp() as uint64,
    );
    pg_atomic_write_u64(&raw mut (*SharedStats).prefetch, 0);
    pg_atomic_write_u64(&raw mut (*SharedStats).hit, 0);
    pg_atomic_write_u64(&raw mut (*SharedStats).skip_init, 0);
    pg_atomic_write_u64(&raw mut (*SharedStats).skip_new, 0);
    pg_atomic_write_u64(&raw mut (*SharedStats).skip_fpw, 0);
    pg_atomic_write_u64(&raw mut (*SharedStats).skip_rep, 0);
}

/*
 * Called when any GUC is changed that affects prefetching.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogPrefetchReconfigure() {
    XLogPrefetchReconfigureCount = XLogPrefetchReconfigureCount.wrapping_add(1);
}

/*
 * Increment a counter in shared memory.  This is equivalent to *counter++ on a
 * plain uint64 without any memory barrier or locking, except on platforms
 * where readers can't read uint64 without possibly observing a torn value.
 */
#[inline(always)]
unsafe fn XLogPrefetchIncrement(counter: *mut pg_atomic_uint64) {
    Assert!(AmStartupProcess() || !IsUnderPostmaster);
    pg_atomic_write_u64(counter, pg_atomic_read_u64(counter).wrapping_add(1));
}

/*
 * Create a prefetcher that is ready to begin prefetching blocks referenced by
 * WAL records.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogPrefetcherAllocate(
    reader: *mut XLogReaderState,
) -> *mut pg_sys::XLogPrefetcher {
    let prefetcher: *mut XLogPrefetcher;
    /* uninitialized in the C; hash_create() reads only the two fields set */
    let mut ctl: HASHCTL = MaybeUninit::zeroed().assume_init();

    prefetcher = palloc0_object::<XLogPrefetcher>();
    (*prefetcher).reader = reader;

    ctl.keysize = size_of::<RelFileLocator>();
    ctl.entrysize = size_of::<XLogPrefetcherFilter>();
    (*prefetcher).filter_table = hash_create(
        c"XLogPrefetcherFilterTable".as_ptr(),
        1024,
        &raw mut ctl,
        HASH_ELEM | HASH_BLOBS,
    );
    dlist_init(&raw mut (*prefetcher).filter_queue);

    (*SharedStats).wal_distance = 0;
    (*SharedStats).block_distance = 0;
    (*SharedStats).io_depth = 0;

    /* First usage will cause streaming_read to be allocated. */
    (*prefetcher).reconfigure_count = XLogPrefetchReconfigureCount.wrapping_sub(1);

    prefetcher.cast::<pg_sys::XLogPrefetcher>()
}

/*
 * Destroy a prefetcher and release all resources.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogPrefetcherFree(prefetcher: *mut pg_sys::XLogPrefetcher) {
    let prefetcher: *mut XLogPrefetcher = prefetcher.cast::<XLogPrefetcher>();

    lrq_free((*prefetcher).streaming_read);
    hash_destroy((*prefetcher).filter_table);
    pfree(prefetcher.cast::<c_void>());
}

/*
 * Provide access to the reader.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogPrefetcherGetReader(
    prefetcher: *mut pg_sys::XLogPrefetcher,
) -> *mut XLogReaderState {
    let prefetcher: *mut XLogPrefetcher = prefetcher.cast::<XLogPrefetcher>();

    (*prefetcher).reader
}

/*
 * Update the statistics visible in the pg_stat_recovery_prefetch view.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogPrefetcherComputeStats(prefetcher: *mut pg_sys::XLogPrefetcher) {
    let prefetcher: *mut XLogPrefetcher = prefetcher.cast::<XLogPrefetcher>();
    let io_depth: uint32;
    let completed: uint32;
    let wal_distance: int64;

    /* How far ahead of replay are we now? */
    if !(*(*prefetcher).reader).decode_queue_tail.is_null() {
        /* (XLogRecPtr - XLogRecPtr, a uint64, converted to int64) */
        wal_distance = (*(*(*prefetcher).reader).decode_queue_tail)
            .lsn
            .wrapping_sub((*(*(*prefetcher).reader).decode_queue_head).lsn)
            as int64;
    } else {
        wal_distance = 0;
    }

    /* How many IOs are currently in flight and completed? */
    io_depth = lrq_inflight((*prefetcher).streaming_read);
    completed = lrq_completed((*prefetcher).streaming_read);

    /* Update the instantaneous stats visible in pg_stat_recovery_prefetch. */
    /* (each is converted to int) */
    (*SharedStats).io_depth = io_depth as c_int;
    (*SharedStats).block_distance = io_depth.wrapping_add(completed) as c_int;
    (*SharedStats).wal_distance = wal_distance as c_int;

    /* (the int is converted to XLogRecPtr) */
    (*prefetcher).next_stats_shm_lsn = (*(*prefetcher).reader)
        .ReadRecPtr
        .wrapping_add(XLOGPREFETCHER_STATS_DISTANCE as XLogRecPtr);
}

/*
 * A callback that examines the next block reference in the WAL, and possibly
 * starts an IO so that a later read will be fast.
 *
 * Returns LRQ_NEXT_AGAIN if no more WAL data is available yet.
 *
 * Returns LRQ_NEXT_IO if the next block reference is for a main fork block
 * that isn't in the buffer pool, and the kernel has been asked to start
 * reading it to make a future read system call faster. An LSN is written to
 * *lsn, and the I/O will be considered to have completed once that LSN is
 * replayed.
 *
 * Returns LRQ_NEXT_NO_IO if we examined the next block reference and found
 * that it was already in the buffer pool, or we decided for various reasons
 * not to prefetch.
 */
unsafe extern "C" fn XLogPrefetcherNextBlock(
    pgsr_private: uintptr_t,
    lsn: *mut XLogRecPtr,
) -> LsnReadQueueNextStatus {
    pg_func!(XLogPrefetcherNextBlock);

    let prefetcher: *mut XLogPrefetcher = pgsr_private as *mut XLogPrefetcher;
    let reader: *mut XLogReaderState = (*prefetcher).reader;
    let replaying_lsn: XLogRecPtr = (*reader).ReadRecPtr;

    /*
     * We keep track of the record and block we're up to between calls with
     * prefetcher->record and prefetcher->next_block_id.
     */
    loop {
        let record: *mut DecodedXLogRecord;

        /* Try to read a new future record, if we don't already have one. */
        if (*prefetcher).record.is_null() {
            let nonblocking: bool;

            /*
             * If there are already records or an error queued up that could
             * be replayed, we don't want to block here.  Otherwise, it's OK
             * to block waiting for more data: presumably the caller has
             * nothing else to do.
             */
            nonblocking = XLogReaderHasQueuedRecordOrError(reader);

            /* Readahead is disabled until we replay past a certain point. */
            if nonblocking && replaying_lsn <= (*prefetcher).no_readahead_until {
                return LRQ_NEXT_AGAIN;
            }

            record = XLogReadAhead((*prefetcher).reader, nonblocking);
            if record.is_null() {
                /*
                 * We can't read any more, due to an error or lack of data in
                 * nonblocking mode.  Don't try to read ahead again until
                 * we've replayed everything already decoded.
                 */
                if nonblocking && !(*(*prefetcher).reader).decode_queue_tail.is_null() {
                    (*prefetcher).no_readahead_until =
                        (*(*(*prefetcher).reader).decode_queue_tail).lsn;
                }

                return LRQ_NEXT_AGAIN;
            }

            /*
             * If prefetching is disabled, we don't need to analyze the record
             * or issue any prefetches.  We just need to cause one record to
             * be decoded.
             */
            if !RecoveryPrefetchEnabled() {
                *lsn = InvalidXLogRecPtr as XLogRecPtr;
                return LRQ_NEXT_NO_IO;
            }

            /* We have a new record to process. */
            (*prefetcher).record = record;
            (*prefetcher).next_block_id = 0;
        } else {
            /* Continue to process from last call, or last loop. */
            record = (*prefetcher).record;
        }

        /*
         * Check for operations that require us to filter out block ranges, or
         * pause readahead completely.
         */
        if replaying_lsn < (*record).lsn {
            let rmid: uint8 = (*record).header.xl_rmid;
            /* (the uint8 and int are computed in int, converted to uint8) */
            let record_type: uint8 = ((*record).header.xl_info as c_int & !XLR_INFO_MASK) as uint8;

            if rmid as c_int == RM_XLOG_ID as c_int {
                if record_type as c_int == XLOG_CHECKPOINT_SHUTDOWN
                    || record_type as c_int == XLOG_END_OF_RECOVERY
                {
                    /*
                     * These records might change the TLI.  Avoid potential
                     * bugs if we were to allow "read TLI" and "replay TLI" to
                     * differ without more analysis.
                     */
                    (*prefetcher).no_readahead_until = (*record).lsn;

                    #[cfg(XLOGPREFETCHER_DEBUG_LEVEL)]
                    elog!(
                        LOG,
                        "suppressing all readahead until %X/%08X is replayed due to possible TLI change",
                        /* LSN_FORMAT_ARGS(record->lsn) */
                        ((*record).lsn >> 32) as uint32,
                        (*record).lsn as uint32
                    );

                    /* Fall through so we move past this record. */
                }
            } else if rmid as c_int == RM_DBASE_ID as c_int {
                /*
                 * When databases are created with the file-copy strategy,
                 * there are no WAL records to tell us about the creation of
                 * individual relations.
                 */
                if record_type as c_int == XLOG_DBASE_CREATE_FILE_COPY {
                    let xlrec: *mut xl_dbase_create_file_copy_rec =
                        (*record).main_data.cast::<xl_dbase_create_file_copy_rec>();
                    let rlocator: RelFileLocator = RelFileLocator {
                        spcOid: InvalidOid,
                        dbOid: (*xlrec).db_id,
                        relNumber: InvalidRelFileNumber,
                    };

                    /*
                     * Don't try to prefetch anything in this database until
                     * it has been created, or we might confuse the blocks of
                     * different generations, if a database OID or
                     * relfilenumber is reused.  It's also more efficient than
                     * discovering that relations don't exist on disk yet with
                     * ENOENT errors.
                     */
                    XLogPrefetcherAddFilter(prefetcher, rlocator, 0, (*record).lsn);

                    #[cfg(XLOGPREFETCHER_DEBUG_LEVEL)]
                    elog!(
                        LOG,
                        "suppressing prefetch in database %u until %X/%08X is replayed due to raw file copy",
                        rlocator.dbOid,
                        /* LSN_FORMAT_ARGS(record->lsn) */
                        ((*record).lsn >> 32) as uint32,
                        (*record).lsn as uint32
                    );
                }
            } else if rmid as c_int == RM_SMGR_ID as c_int {
                if record_type as c_int == XLOG_SMGR_CREATE {
                    let xlrec: *mut xl_smgr_create = (*record).main_data.cast::<xl_smgr_create>();

                    if (*xlrec).forkNum == MAIN_FORKNUM {
                        /*
                         * Don't prefetch anything for this whole relation
                         * until it has been created.  Otherwise we might
                         * confuse the blocks of different generations, if a
                         * relfilenumber is reused.  This also avoids the need
                         * to discover the problem via extra syscalls that
                         * report ENOENT.
                         */
                        XLogPrefetcherAddFilter(prefetcher, (*xlrec).rlocator, 0, (*record).lsn);

                        #[cfg(XLOGPREFETCHER_DEBUG_LEVEL)]
                        elog!(
                            LOG,
                            "suppressing prefetch in relation %u/%u/%u until %X/%08X is replayed, which creates the relation",
                            (*xlrec).rlocator.spcOid,
                            (*xlrec).rlocator.dbOid,
                            (*xlrec).rlocator.relNumber,
                            /* LSN_FORMAT_ARGS(record->lsn) */
                            ((*record).lsn >> 32) as uint32,
                            (*record).lsn as uint32
                        );
                    }
                } else if record_type as c_int == XLOG_SMGR_TRUNCATE {
                    let xlrec: *mut xl_smgr_truncate =
                        (*record).main_data.cast::<xl_smgr_truncate>();

                    /*
                     * Don't consider prefetching anything in the truncated
                     * range until the truncation has been performed.
                     */
                    XLogPrefetcherAddFilter(
                        prefetcher,
                        (*xlrec).rlocator,
                        (*xlrec).blkno,
                        (*record).lsn,
                    );

                    #[cfg(XLOGPREFETCHER_DEBUG_LEVEL)]
                    elog!(
                        LOG,
                        "suppressing prefetch in relation %u/%u/%u from block %u until %X/%08X is replayed, which truncates the relation",
                        (*xlrec).rlocator.spcOid,
                        (*xlrec).rlocator.dbOid,
                        (*xlrec).rlocator.relNumber,
                        (*xlrec).blkno,
                        /* LSN_FORMAT_ARGS(record->lsn) */
                        ((*record).lsn >> 32) as uint32,
                        (*record).lsn as uint32
                    );
                }
            }
        }

        /* Scan the block references, starting where we left off last time. */
        while (*prefetcher).next_block_id <= (*record).max_block_id {
            /* int block_id = prefetcher->next_block_id++; */
            let block_id: c_int = (*prefetcher).next_block_id;
            (*prefetcher).next_block_id = (*prefetcher).next_block_id.wrapping_add(1);
            let block: *mut DecodedBkpBlock = (&raw mut (*record).blocks)
                .cast::<DecodedBkpBlock>()
                .offset(block_id as isize);
            let reln: SMgrRelation;
            let result: PrefetchBufferResult;

            if !(*block).in_use {
                continue;
            }

            Assert!(!BufferIsValid((*block).prefetch_buffer));

            /*
             * Record the LSN of this record.  When it's replayed,
             * LsnReadQueue will consider any IOs submitted for earlier LSNs
             * to be finished.
             */
            *lsn = (*record).lsn;

            /* We don't try to prefetch anything but the main fork for now. */
            if (*block).forknum != MAIN_FORKNUM {
                return LRQ_NEXT_NO_IO;
            }

            /*
             * If there is a full page image attached, we won't be reading the
             * page, so don't bother trying to prefetch.
             */
            if (*block).has_image {
                XLogPrefetchIncrement(&raw mut (*SharedStats).skip_fpw);
                return LRQ_NEXT_NO_IO;
            }

            /* There is no point in reading a page that will be zeroed. */
            if ((*block).flags as c_int & BKPBLOCK_WILL_INIT) != 0 {
                XLogPrefetchIncrement(&raw mut (*SharedStats).skip_init);
                return LRQ_NEXT_NO_IO;
            }

            /* Should we skip prefetching this block due to a filter? */
            if XLogPrefetcherIsFiltered(prefetcher, (*block).rlocator, (*block).blkno) {
                XLogPrefetchIncrement(&raw mut (*SharedStats).skip_new);
                return LRQ_NEXT_NO_IO;
            }

            /* There is no point in repeatedly prefetching the same block. */
            let mut i: c_int = 0;
            while i < XLOGPREFETCHER_SEQ_WINDOW_SIZE {
                if (*block).blkno == *recent_block_at(prefetcher, i)
                    && RelFileLocatorEquals((*block).rlocator, *recent_rlocator_at(prefetcher, i))
                {
                    /*
                     * XXX If we also remembered where it was, we could set
                     * recent_buffer so that recovery could skip smgropen()
                     * and a buffer table lookup.
                     */
                    XLogPrefetchIncrement(&raw mut (*SharedStats).skip_rep);
                    return LRQ_NEXT_NO_IO;
                }
                i += 1;
            }
            *recent_rlocator_at(prefetcher, (*prefetcher).recent_idx) = (*block).rlocator;
            *recent_block_at(prefetcher, (*prefetcher).recent_idx) = (*block).blkno;
            /* (recent_idx is between 0 and XLOGPREFETCHER_SEQ_WINDOW_SIZE - 1) */
            (*prefetcher).recent_idx =
                ((*prefetcher).recent_idx + 1) % XLOGPREFETCHER_SEQ_WINDOW_SIZE;

            /*
             * We could try to have a fast path for repeated references to the
             * same relation (with some scheme to handle invalidations
             * safely), but for now we'll call smgropen() every time.
             */
            reln = smgropen((*block).rlocator, INVALID_PROC_NUMBER);

            /*
             * If the relation file doesn't exist on disk, for example because
             * we're replaying after a crash and the file will be created and
             * then unlinked by WAL that hasn't been replayed yet, suppress
             * further prefetching in the relation until this record is
             * replayed.
             */
            if !smgrexists(reln, MAIN_FORKNUM) {
                #[cfg(XLOGPREFETCHER_DEBUG_LEVEL)]
                elog!(
                    LOG,
                    "suppressing all prefetch in relation %u/%u/%u until %X/%08X is replayed, because the relation does not exist on disk",
                    (*reln).smgr_rlocator.locator.spcOid,
                    (*reln).smgr_rlocator.locator.dbOid,
                    (*reln).smgr_rlocator.locator.relNumber,
                    /* LSN_FORMAT_ARGS(record->lsn) */
                    ((*record).lsn >> 32) as uint32,
                    (*record).lsn as uint32
                );
                XLogPrefetcherAddFilter(prefetcher, (*block).rlocator, 0, (*record).lsn);
                XLogPrefetchIncrement(&raw mut (*SharedStats).skip_new);
                return LRQ_NEXT_NO_IO;
            }

            /*
             * If the relation isn't big enough to contain the referenced
             * block yet, suppress prefetching of this block and higher until
             * this record is replayed.
             */
            if (*block).blkno >= smgrnblocks(reln, (*block).forknum) {
                #[cfg(XLOGPREFETCHER_DEBUG_LEVEL)]
                elog!(
                    LOG,
                    "suppressing prefetch in relation %u/%u/%u from block %u until %X/%08X is replayed, because the relation is too small",
                    (*reln).smgr_rlocator.locator.spcOid,
                    (*reln).smgr_rlocator.locator.dbOid,
                    (*reln).smgr_rlocator.locator.relNumber,
                    (*block).blkno,
                    /* LSN_FORMAT_ARGS(record->lsn) */
                    ((*record).lsn >> 32) as uint32,
                    (*record).lsn as uint32
                );
                XLogPrefetcherAddFilter(
                    prefetcher,
                    (*block).rlocator,
                    (*block).blkno,
                    (*record).lsn,
                );
                XLogPrefetchIncrement(&raw mut (*SharedStats).skip_new);
                return LRQ_NEXT_NO_IO;
            }

            /* Try to initiate prefetching. */
            result = PrefetchSharedBuffer(reln, (*block).forknum, (*block).blkno);
            if BufferIsValid(result.recent_buffer) {
                /* Cache hit, nothing to do. */
                XLogPrefetchIncrement(&raw mut (*SharedStats).hit);
                (*block).prefetch_buffer = result.recent_buffer;
                return LRQ_NEXT_NO_IO;
            } else if result.initiated_io {
                /* Cache miss, I/O (presumably) started. */
                XLogPrefetchIncrement(&raw mut (*SharedStats).prefetch);
                (*block).prefetch_buffer = InvalidBuffer;
                return LRQ_NEXT_IO;
            } else if (io_direct_flags & IO_DIRECT_DATA) == 0 {
                /*
                 * This shouldn't be possible, because we already determined
                 * that the relation exists on disk and is big enough.
                 * Something is wrong with the cache invalidation for
                 * smgrexists(), smgrnblocks(), or the file was unlinked or
                 * truncated beneath our feet?
                 */
                elog!(
                    ERROR,
                    "could not prefetch relation %u/%u/%u block %u",
                    (*reln).smgr_rlocator.locator.spcOid,
                    (*reln).smgr_rlocator.locator.dbOid,
                    (*reln).smgr_rlocator.locator.relNumber,
                    (*block).blkno
                );
            }
        }

        /*
         * Several callsites need to be able to read exactly one record
         * without any internal readahead.  Examples: PerformWalRecovery()
         * trying to read the first record that follows a checkpoint has emode
         * set to PANIC, which might otherwise cause XLogPageRead() to panic
         * on some future page, and FinishWalRecovery() determining where to
         * start writing WAL next, which depends on the contents of the
         * reader's internal buffer after reading one record. Therefore, don't
         * even think about prefetching until the first record after
         * XLogPrefetcherBeginRead() has been consumed.
         */
        if !(*(*prefetcher).reader).decode_queue_tail.is_null()
            && (*(*(*prefetcher).reader).decode_queue_tail).lsn == (*prefetcher).begin_ptr
        {
            return LRQ_NEXT_AGAIN;
        }

        /* Advance to the next record. */
        (*prefetcher).record = null_mut();
    }
    /* pg_unreachable(); (the loop does not end) */
}

/*
 * Expose statistics about recovery prefetching.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_recovery_prefetch(fcinfo: FunctionCallInfo) -> Datum {
    /* #define PG_STAT_GET_RECOVERY_PREFETCH_COLS 10 */
    const PG_STAT_GET_RECOVERY_PREFETCH_COLS: usize = 10;
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    /* uninitialized in the C; every element is set before the use */
    let mut values: [Datum; PG_STAT_GET_RECOVERY_PREFETCH_COLS] =
        [0; PG_STAT_GET_RECOVERY_PREFETCH_COLS];
    /* uninitialized in the C; the loop below sets every element */
    let mut nulls: [bool; PG_STAT_GET_RECOVERY_PREFETCH_COLS] =
        [false; PG_STAT_GET_RECOVERY_PREFETCH_COLS];

    InitMaterializedSRF(fcinfo, 0);

    let mut i: usize = 0;
    while i < PG_STAT_GET_RECOVERY_PREFETCH_COLS {
        nulls[i] = false;
        i += 1;
    }

    /* (each uint64 is converted to the TimestampTz or int64 parameter) */
    values[0] =
        TimestampTzGetDatum(pg_atomic_read_u64(&raw mut (*SharedStats).reset_time) as TimestampTz);
    values[1] = Int64GetDatum(pg_atomic_read_u64(&raw mut (*SharedStats).prefetch) as int64);
    values[2] = Int64GetDatum(pg_atomic_read_u64(&raw mut (*SharedStats).hit) as int64);
    values[3] = Int64GetDatum(pg_atomic_read_u64(&raw mut (*SharedStats).skip_init) as int64);
    values[4] = Int64GetDatum(pg_atomic_read_u64(&raw mut (*SharedStats).skip_new) as int64);
    values[5] = Int64GetDatum(pg_atomic_read_u64(&raw mut (*SharedStats).skip_fpw) as int64);
    values[6] = Int64GetDatum(pg_atomic_read_u64(&raw mut (*SharedStats).skip_rep) as int64);
    values[7] = Int32GetDatum((*SharedStats).wal_distance);
    values[8] = Int32GetDatum((*SharedStats).block_distance);
    values[9] = Int32GetDatum((*SharedStats).io_depth);
    tuplestore_putvalues(
        (*rsinfo).setResult,
        (*rsinfo).setDesc,
        values.as_ptr(),
        nulls.as_ptr(),
    );

    0 as Datum
}

/*
 * Don't prefetch any blocks >= 'blockno' from a given 'rlocator', until 'lsn'
 * has been replayed.
 */
#[inline(always)]
unsafe fn XLogPrefetcherAddFilter(
    prefetcher: *mut XLogPrefetcher,
    rlocator: RelFileLocator,
    blockno: BlockNumber,
    lsn: XLogRecPtr,
) {
    let filter: *mut XLogPrefetcherFilter;
    /* uninitialized in the C; hash_search() sets it */
    let mut found: bool = false;

    filter = hash_search(
        (*prefetcher).filter_table,
        (&raw const rlocator).cast::<c_void>(),
        HASH_ENTER,
        &raw mut found,
    )
    .cast::<XLogPrefetcherFilter>();
    if !found {
        /*
         * Don't allow any prefetching of this block or higher until replayed.
         */
        (*filter).filter_until_replayed = lsn;
        (*filter).filter_from_block = blockno;
        dlist_push_head(&raw mut (*prefetcher).filter_queue, &raw mut (*filter).link);
    } else {
        /*
         * We were already filtering this rlocator.  Extend the filter's
         * lifetime to cover this WAL record, but leave the lower of the block
         * numbers there because we don't want to have to track individual
         * blocks.
         */
        (*filter).filter_until_replayed = lsn;
        dlist_delete(&raw mut (*filter).link);
        dlist_push_head(&raw mut (*prefetcher).filter_queue, &raw mut (*filter).link);
        (*filter).filter_from_block = Min((*filter).filter_from_block, blockno);
    }
}

/*
 * Have we replayed any records that caused us to begin filtering a block
 * range?  That means that relations should have been created, extended or
 * dropped as required, so we can stop filtering out accesses to a given
 * relfilenumber.
 */
#[inline(always)]
unsafe fn XLogPrefetcherCompleteFilters(
    prefetcher: *mut XLogPrefetcher,
    replaying_lsn: XLogRecPtr,
) {
    while !dlist_is_empty(&raw mut (*prefetcher).filter_queue) {
        let filter: *mut XLogPrefetcherFilter = dlist_tail_element!(
            XLogPrefetcherFilter,
            link,
            &raw mut (*prefetcher).filter_queue
        );

        if (*filter).filter_until_replayed >= replaying_lsn {
            break;
        }

        dlist_delete(&raw mut (*filter).link);
        hash_search(
            (*prefetcher).filter_table,
            filter.cast::<c_void>(),
            HASH_REMOVE,
            null_mut(),
        );
    }
}

/*
 * Check if a given block should be skipped due to a filter.
 */
#[inline(always)]
unsafe fn XLogPrefetcherIsFiltered(
    prefetcher: *mut XLogPrefetcher,
    mut rlocator: RelFileLocator,
    blockno: BlockNumber,
) -> bool {
    pg_func!(XLogPrefetcherIsFiltered);

    /*
     * Test for empty queue first, because we expect it to be empty most of
     * the time and we can avoid the hash table lookup in that case.
     */
    if !dlist_is_empty(&raw mut (*prefetcher).filter_queue) {
        let mut filter: *mut XLogPrefetcherFilter;

        /* See if the block range is filtered. */
        filter = hash_search(
            (*prefetcher).filter_table,
            (&raw const rlocator).cast::<c_void>(),
            HASH_FIND,
            null_mut(),
        )
        .cast::<XLogPrefetcherFilter>();
        if !filter.is_null() && (*filter).filter_from_block <= blockno {
            #[cfg(XLOGPREFETCHER_DEBUG_LEVEL)]
            elog!(
                LOG,
                "prefetch of %u/%u/%u block %u suppressed; filtering until LSN %X/%08X is replayed (blocks >= %u filtered)",
                rlocator.spcOid,
                rlocator.dbOid,
                rlocator.relNumber,
                blockno,
                /* LSN_FORMAT_ARGS(filter->filter_until_replayed) */
                ((*filter).filter_until_replayed >> 32) as uint32,
                (*filter).filter_until_replayed as uint32,
                (*filter).filter_from_block
            );
            return true;
        }

        /* See if the whole database is filtered. */
        rlocator.relNumber = InvalidRelFileNumber;
        rlocator.spcOid = InvalidOid;
        filter = hash_search(
            (*prefetcher).filter_table,
            (&raw const rlocator).cast::<c_void>(),
            HASH_FIND,
            null_mut(),
        )
        .cast::<XLogPrefetcherFilter>();
        if !filter.is_null() {
            #[cfg(XLOGPREFETCHER_DEBUG_LEVEL)]
            elog!(
                LOG,
                "prefetch of %u/%u/%u block %u suppressed; filtering until LSN %X/%08X is replayed (whole database)",
                rlocator.spcOid,
                rlocator.dbOid,
                rlocator.relNumber,
                blockno,
                /* LSN_FORMAT_ARGS(filter->filter_until_replayed) */
                ((*filter).filter_until_replayed >> 32) as uint32,
                (*filter).filter_until_replayed as uint32
            );
            return true;
        }
    }

    false
}

/*
 * A wrapper for XLogBeginRead() that also resets the prefetcher.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogPrefetcherBeginRead(
    prefetcher: *mut pg_sys::XLogPrefetcher,
    recPtr: XLogRecPtr,
) {
    let prefetcher: *mut XLogPrefetcher = prefetcher.cast::<XLogPrefetcher>();

    /* This will forget about any in-flight IO. */
    (*prefetcher).reconfigure_count = (*prefetcher).reconfigure_count.wrapping_sub(1);

    /* Book-keeping to avoid readahead on first read. */
    (*prefetcher).begin_ptr = recPtr;

    (*prefetcher).no_readahead_until = InvalidXLogRecPtr as XLogRecPtr;

    /* This will forget about any queued up records in the decoder. */
    XLogBeginRead((*prefetcher).reader, recPtr);
}

/*
 * A wrapper for XLogReadRecord() that provides the same interface, but also
 * tries to initiate I/O for blocks referenced in future WAL records.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogPrefetcherReadRecord(
    prefetcher: *mut pg_sys::XLogPrefetcher,
    errmsg: *mut *mut c_char,
) -> *mut XLogRecord {
    let prefetcher: *mut XLogPrefetcher = prefetcher.cast::<XLogPrefetcher>();
    let record: *mut DecodedXLogRecord;
    let replayed_up_to: XLogRecPtr;

    /*
     * See if it's time to reset the prefetching machinery, because a relevant
     * GUC was changed.
     */
    if XLogPrefetchReconfigureCount != (*prefetcher).reconfigure_count {
        let max_distance: uint32;
        let max_inflight: uint32;

        if !(*prefetcher).streaming_read.is_null() {
            lrq_free((*prefetcher).streaming_read);
        }

        if RecoveryPrefetchEnabled() {
            Assert!(maintenance_io_concurrency > 0);
            /* (the int is converted to uint32) */
            max_inflight = maintenance_io_concurrency as uint32;
            max_distance = max_inflight.wrapping_mul(XLOGPREFETCHER_DISTANCE_MULTIPLIER as uint32);
        } else {
            max_inflight = 1;
            max_distance = 1;
        }

        (*prefetcher).streaming_read = lrq_alloc(
            max_distance,
            max_inflight,
            prefetcher as uintptr_t,
            Some(XLogPrefetcherNextBlock),
        );

        (*prefetcher).reconfigure_count = XLogPrefetchReconfigureCount;
    }

    /*
     * Release last returned record, if there is one, as it's now been
     * replayed.
     */
    replayed_up_to = XLogReleasePreviousRecord((*prefetcher).reader);

    /*
     * Can we drop any filters yet?  If we were waiting for a relation to be
     * created or extended, it is now OK to access blocks in the covered
     * range.
     */
    XLogPrefetcherCompleteFilters(prefetcher, replayed_up_to);

    /*
     * All IO initiated by earlier WAL is now completed.  This might trigger
     * further prefetching.
     */
    lrq_complete_lsn((*prefetcher).streaming_read, replayed_up_to);

    /*
     * If there's nothing queued yet, then start prefetching to cause at least
     * one record to be queued.
     */
    if !XLogReaderHasQueuedRecordOrError((*prefetcher).reader) {
        Assert!(lrq_inflight((*prefetcher).streaming_read) == 0);
        Assert!(lrq_completed((*prefetcher).streaming_read) == 0);
        lrq_prefetch((*prefetcher).streaming_read);
    }

    /* Read the next record. */
    record = XLogNextRecord((*prefetcher).reader, errmsg);
    if record.is_null() {
        return null_mut();
    }

    /*
     * The record we just got is the "current" one, for the benefit of the
     * XLogRecXXX() macros.
     */
    Assert!(record == (*(*prefetcher).reader).record);

    /*
     * If maintenance_io_concurrency is set very low, we might have started
     * prefetching some but not all of the blocks referenced in the record
     * we're about to return.  Forget about the rest of the blocks in this
     * record by dropping the prefetcher's reference to it.
     */
    if record == (*prefetcher).record {
        (*prefetcher).record = null_mut();
    }

    /*
     * See if it's time to compute some statistics, because enough WAL has
     * been processed.
     */
    if (*record).lsn >= (*prefetcher).next_stats_shm_lsn {
        XLogPrefetcherComputeStats(prefetcher.cast::<pg_sys::XLogPrefetcher>());
    }

    Assert!(record == (*(*prefetcher).reader).record);

    &raw mut (*record).header
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_recovery_prefetch(
    new_value: *mut c_int,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    pg_func!(check_recovery_prefetch);

    #[cfg(not(USE_PREFETCH))]
    {
        if *new_value == RECOVERY_PREFETCH_ON as c_int {
            GUC_check_errdetail!(
                "\"recovery_prefetch\" is not supported on platforms that lack support for issuing read-ahead advice."
            );
            return false;
        }
    }

    true
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_recovery_prefetch(new_value: c_int, extra: *mut c_void) {
    /* Reconfigure prefetching, because a setting it depends on changed. */
    recovery_prefetch = new_value;
    if AmStartupProcess() {
        XLogPrefetchReconfigure();
    }
}
