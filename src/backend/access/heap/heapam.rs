/*-------------------------------------------------------------------------
 *
 * heapam.rs
 *	  heap access method code
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/heap/heapam.rs
 *
 * Ported from heapam.c.
 *
 *
 * INTERFACE ROUTINES
 *		heap_beginscan	- begin relation scan
 *		heap_rescan		- restart a relation scan
 *		heap_endscan	- end relation scan
 *		heap_getnext	- retrieve next tuple in scan
 *		heap_fetch		- retrieve tuple with given tid
 *		heap_insert		- insert tuple into a relation
 *		heap_multi_insert - insert multiple tuples into a relation
 *		heap_delete		- delete a tuple from a relation
 *		heap_update		- replace a tuple in a relation with another tuple
 *
 * NOTES
 *	  This file contains the heap_ routines which implement
 *	  the POSTGRES heap access method used for all POSTGRES
 *	  relations.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, align_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(heap_setscanlimits(_, _, _));
pg_check_decl!(heap_prepare_pagescan(_));
pg_check_decl!(heap_beginscan(_, _, _, _, _, _));
pg_check_decl!(heap_rescan(_, _, _, _, _, _));
pg_check_decl!(heap_endscan(_));
pg_check_decl!(heap_getnext(_, _));
pg_check_decl!(heap_getnextslot(_, _, _));
pg_check_decl!(heap_set_tidrange(_, _, _));
pg_check_decl!(heap_getnextslot_tidrange(_, _, _));
pg_check_decl!(heap_fetch(_, _, _, _, _));
pg_check_decl!(heap_get_latest_tid(_, _));
pg_check_decl!(GetBulkInsertState());
pg_check_decl!(FreeBulkInsertState(_));
pg_check_decl!(ReleaseBulkInsertStatePin(_));
pg_check_decl!(heap_insert(_, _, _, _, _));
pg_check_decl!(heap_multi_insert(_, _, _, _, _, _));
pg_check_decl!(simple_heap_insert(_, _));
pg_check_decl!(heap_delete(_, _, _, _, _, _, _));
pg_check_decl!(simple_heap_delete(_, _));
pg_check_decl!(heap_update(_, _, _, _, _, _, _, _, _, _));
pg_check_decl!(simple_heap_update(_, _, _, _));
pg_check_decl!(heap_lock_tuple(_, _, _, _, _, _, _, _));
pg_check_decl!(heap_finish_speculative(_, _));
pg_check_decl!(heap_abort_speculative(_, _));
pg_check_decl!(heap_inplace_lock(_, _, _, _, _));
pg_check_decl!(heap_inplace_update_and_unlock(_, _, _, _));
pg_check_decl!(heap_inplace_unlock(_, _, _));
pg_check_decl!(heap_prepare_freeze_tuple(_, _, _, _, _));
pg_check_decl!(heap_pre_freeze_checks(_, _, _));
pg_check_decl!(heap_freeze_prepared_tuples(_, _, _));
pg_check_decl!(heap_freeze_tuple(_, _, _, _, _));
pg_check_decl!(HeapTupleGetUpdateXid(_));
pg_check_decl!(heap_tuple_needs_eventual_freeze(_));
pg_check_decl!(heap_tuple_should_freeze(_, _, _, _));
pg_check_decl!(HeapTupleHeaderAdvanceConflictHorizon(_, _));
pg_check_decl!(heap_index_delete_tuples(_, _));
pg_check_decl!(HeapCheckForSerializableConflictOut(_, _, _, _, _));

/*
 * The C's forward declarations of its static functions:
 *
 * static HeapTuple heap_prepare_insert(Relation relation, HeapTuple tup,
 *									 TransactionId xid, CommandId cid, uint32 options);
 * static XLogRecPtr log_heap_update(Relation reln, Buffer oldbuf,
 *								  Buffer vmbuffer_old, Buffer newbuf,
 *								  Buffer vmbuffer_new, HeapTuple oldtup,
 *								  HeapTuple newtup, HeapTuple old_key_tuple,
 *								  bool all_visible_cleared, bool new_all_visible_cleared,
 *								  bool walLogical);
 * #ifdef USE_ASSERT_CHECKING
 * static void check_lock_if_inplace_updateable_rel(Relation relation,
 *												 const ItemPointerData *otid,
 *												 HeapTuple newtup);
 * static void check_inplace_rel_lock(HeapTuple oldtup);
 * #endif
 * static Bitmapset *HeapDetermineColumnsInfo(Relation relation,
 *										   Bitmapset *interesting_cols,
 *										   Bitmapset *external_cols,
 *										   HeapTuple oldtup, HeapTuple newtup,
 *										   bool *has_external);
 * static bool heap_acquire_tuplock(Relation relation, const ItemPointerData *tid,
 *								 LockTupleMode mode, LockWaitPolicy wait_policy,
 *								 bool *have_tuple_lock);
 * static inline BlockNumber heapgettup_advance_block(HeapScanDesc scan,
 *												   BlockNumber block,
 *												   ScanDirection dir);
 * static pg_noinline BlockNumber heapgettup_initial_block(HeapScanDesc scan,
 *														ScanDirection dir);
 * static void compute_new_xmax_infomask(TransactionId xmax, uint16 old_infomask,
 *									  uint16 old_infomask2, TransactionId add_to_xmax,
 *									  LockTupleMode mode, bool is_update,
 *									  TransactionId *result_xmax, uint16 *result_infomask,
 *									  uint16 *result_infomask2);
 * static TM_Result heap_lock_updated_tuple(Relation rel,
 *										 uint16 prior_infomask,
 *										 TransactionId prior_raw_xmax,
 *										 const ItemPointerData *prior_ctid,
 *										 TransactionId xid,
 *										 LockTupleMode mode);
 * static void GetMultiXactIdHintBits(MultiXactId multi, uint16 *new_infomask,
 *								   uint16 *new_infomask2);
 * static TransactionId MultiXactIdGetUpdateXid(TransactionId xmax,
 *											 uint16 t_infomask);
 * static bool DoesMultiXactIdConflict(MultiXactId multi, uint16 infomask,
 *									LockTupleMode lockmode, bool *current_is_member);
 * static void MultiXactIdWait(MultiXactId multi, MultiXactStatus status, uint16 infomask,
 *							Relation rel, const ItemPointerData *ctid, XLTW_Oper oper,
 *							int *remaining);
 * static bool ConditionalMultiXactIdWait(MultiXactId multi, MultiXactStatus status,
 *									   uint16 infomask, Relation rel, int *remaining,
 *									   bool logLockFailure);
 * static void index_delete_sort(TM_IndexDeleteOp *delstate);
 * static int	bottomup_sort_and_shrink(TM_IndexDeleteOp *delstate);
 * static XLogRecPtr log_heap_new_cid(Relation relation, HeapTuple tup);
 * static HeapTuple ExtractReplicaIdentity(Relation relation, HeapTuple tp, bool key_required,
 *										bool *copy);
 */

/*
 * This table lists the heavyweight lock mode that corresponds to each tuple
 * lock mode, as well as one or two corresponding MultiXactStatus values:
 * .lockstatus to merely lock tuples, and .updstatus to update them.  The
 * latter is set to -1 if the corresponding tuple lock mode does not allow
 * updating tuples -- see get_mxact_status_for_lock().
 *
 * These interact with InplaceUpdateTupleLock, an alias for ExclusiveLock.
 *
 * Don't look at lockstatus/updstatus directly!  Use get_mxact_status_for_lock
 * instead.
 */
/// The element type of `tupleLockExtraInfo[]`: an anonymous struct in the C.
#[repr(C)]
struct tupleLockExtraInfo_t {
    hwlock: LOCKMODE,
    lockstatus: c_int,
    updstatus: c_int,
}

/* sizeof and offsetof as in the C (a C program compiled against 19.0's headers) */
const _: () = assert!(size_of::<tupleLockExtraInfo_t>() == 12);
const _: () = assert!(align_of::<tupleLockExtraInfo_t>() == 4);
const _: () = assert!(core::mem::offset_of!(tupleLockExtraInfo_t, hwlock) == 0);
const _: () = assert!(core::mem::offset_of!(tupleLockExtraInfo_t, lockstatus) == 4);
const _: () = assert!(core::mem::offset_of!(tupleLockExtraInfo_t, updstatus) == 8);

/* the designated initializers [LockTupleKeyShare] .. [LockTupleExclusive] */
const _: () = assert!(
    LockTupleKeyShare == 0
        && LockTupleShare == 1
        && LockTupleNoKeyExclusive == 2
        && LockTupleExclusive == 3
);

static tupleLockExtraInfo: [tupleLockExtraInfo_t; 4] = [
    /* [LockTupleKeyShare] */
    tupleLockExtraInfo_t {
        hwlock: AccessShareLock,
        lockstatus: MultiXactStatusForKeyShare as c_int,
        /* KeyShare does not allow updating tuples */
        updstatus: -1,
    },
    /* [LockTupleShare] */
    tupleLockExtraInfo_t {
        hwlock: RowShareLock,
        lockstatus: MultiXactStatusForShare as c_int,
        /* Share does not allow updating tuples */
        updstatus: -1,
    },
    /* [LockTupleNoKeyExclusive] */
    tupleLockExtraInfo_t {
        hwlock: ExclusiveLock,
        lockstatus: MultiXactStatusForNoKeyUpdate as c_int,
        updstatus: MultiXactStatusNoKeyUpdate as c_int,
    },
    /* [LockTupleExclusive] */
    tupleLockExtraInfo_t {
        hwlock: AccessExclusiveLock,
        lockstatus: MultiXactStatusForUpdate as c_int,
        updstatus: MultiXactStatusUpdate as c_int,
    },
];

/* Get the LOCKMODE for a given MultiXactStatus */
/// `#define LOCKMODE_from_mxstatus(status) (tupleLockExtraInfo[TUPLOCK_from_mxstatus((status))].hwlock)`
///
/// No bounds check, as in the C.
#[inline(always)]
unsafe fn LOCKMODE_from_mxstatus(status: MultiXactStatus) -> LOCKMODE {
    (*tupleLockExtraInfo
        .as_ptr()
        .wrapping_offset(TUPLOCK_from_mxstatus(status) as isize))
    .hwlock
}

/*
 * Acquire heavyweight locks on tuples, using a LockTupleMode strength value.
 * This is more readable than having every caller translate it to lock.h's
 * LOCKMODE.
 */
/// `#define LockTupleTuplock(rel, tup, mode) LockTuple((rel), (tup), tupleLockExtraInfo[mode].hwlock)`
#[inline(always)]
unsafe fn LockTupleTuplock(rel: Relation, tup: *const ItemPointerData, mode: LockTupleMode) {
    LockTuple(
        rel,
        tup,
        (*tupleLockExtraInfo.as_ptr().wrapping_add(mode as usize)).hwlock,
    );
}
/// `#define UnlockTupleTuplock(rel, tup, mode) UnlockTuple((rel), (tup), tupleLockExtraInfo[mode].hwlock)`
#[inline(always)]
unsafe fn UnlockTupleTuplock(rel: Relation, tup: *const ItemPointerData, mode: LockTupleMode) {
    UnlockTuple(
        rel,
        tup,
        (*tupleLockExtraInfo.as_ptr().wrapping_add(mode as usize)).hwlock,
    );
}
/// `#define ConditionalLockTupleTuplock(rel, tup, mode, log) ConditionalLockTuple((rel), (tup), tupleLockExtraInfo[mode].hwlock, (log))`
#[inline(always)]
unsafe fn ConditionalLockTupleTuplock(
    rel: Relation,
    tup: *const ItemPointerData,
    mode: LockTupleMode,
    log: bool,
) -> bool {
    ConditionalLockTuple(
        rel,
        tup,
        (*tupleLockExtraInfo.as_ptr().wrapping_add(mode as usize)).hwlock,
        log,
    )
}

/* #ifdef USE_PREFETCH */
/*
 * heap_index_delete_tuples and index_delete_prefetch_buffer use this
 * structure to coordinate prefetching activity
 */
#[cfg(USE_PREFETCH)]
#[repr(C)]
struct IndexDeletePrefetchState {
    cur_hblkno: BlockNumber,
    next_item: c_int,
    ndeltids: c_int,
    deltids: *mut TM_IndexDelete,
}

#[cfg(USE_PREFETCH)]
const _: () = {
    /* sizeof and offsetof as in the C, on 64-bit platforms */
    assert!(size_of::<IndexDeletePrefetchState>() == 24);
    assert!(align_of::<IndexDeletePrefetchState>() == 8);
    assert!(core::mem::offset_of!(IndexDeletePrefetchState, cur_hblkno) == 0);
    assert!(core::mem::offset_of!(IndexDeletePrefetchState, next_item) == 4);
    assert!(core::mem::offset_of!(IndexDeletePrefetchState, ndeltids) == 8);
    assert!(core::mem::offset_of!(IndexDeletePrefetchState, deltids) == 16);
};
/* #endif */

/* heap_index_delete_tuples bottom-up index deletion costing constants */
const BOTTOMUP_MAX_NBLOCKS: c_int = 6;
const BOTTOMUP_TOLERANCE_NBLOCKS: c_int = 3;

/*
 * heap_index_delete_tuples uses this when determining which heap blocks it
 * must visit to help its bottom-up index deletion caller
 */
#[repr(C)]
struct IndexDeleteCounts {
    npromisingtids: int16, /* Number of "promising" TIDs in group */
    ntids: int16,          /* Number of TIDs in group */
    ifirsttid: int16,      /* Offset to group's first deltid */
}

/* sizeof and offsetof as in the C */
const _: () = assert!(size_of::<IndexDeleteCounts>() == 6);
const _: () = assert!(align_of::<IndexDeleteCounts>() == 2);
const _: () = assert!(core::mem::offset_of!(IndexDeleteCounts, npromisingtids) == 0);
const _: () = assert!(core::mem::offset_of!(IndexDeleteCounts, ntids) == 2);
const _: () = assert!(core::mem::offset_of!(IndexDeleteCounts, ifirsttid) == 4);

/*
 * This table maps tuple lock strength values for each particular
 * MultiXactStatus value.
 */
static MultiXactStatusLock: [c_int; (MaxMultiXactStatus + 1) as usize] = [
    LockTupleKeyShare as c_int,       /* ForKeyShare */
    LockTupleShare as c_int,          /* ForShare */
    LockTupleNoKeyExclusive as c_int, /* ForNoKeyUpdate */
    LockTupleExclusive as c_int,      /* ForUpdate */
    LockTupleNoKeyExclusive as c_int, /* NoKeyUpdate */
    LockTupleExclusive as c_int,      /* Update */
];

/* Get the LockTupleMode for a given MultiXactStatus */
/// `#define TUPLOCK_from_mxstatus(status) (MultiXactStatusLock[(status)])`
///
/// No bounds check, as in the C. The value is an int.
#[inline(always)]
unsafe fn TUPLOCK_from_mxstatus(status: MultiXactStatus) -> c_int {
    *MultiXactStatusLock.as_ptr().wrapping_add(status as usize)
}

/*
 * Check that we have a valid snapshot if we might need TOAST access.
 */
#[inline]
unsafe fn AssertHasSnapshotForToast(rel: Relation) {
    /* #ifdef USE_ASSERT_CHECKING */
    if ASSERT_CHECKING {
        /* bootstrap mode in particular breaks this rule */
        if !IsNormalProcessingMode() {
            return;
        }

        /* if the relation doesn't have a TOAST table, we are good */
        if !OidIsValid((*(*rel).rd_rel).reltoastrelid) {
            return;
        }

        Assert!(HaveRegisteredOrActiveSnapshot());
    } /* USE_ASSERT_CHECKING */
}

/* ----------------------------------------------------------------
 *						 heap support routines
 * ----------------------------------------------------------------
 */

/*
 * Streaming read API callback for parallel sequential scans. Returns the next
 * block the caller wants from the read stream or InvalidBlockNumber when done.
 */
unsafe extern "C" fn heap_scan_stream_read_next_parallel(
    stream: *mut ReadStream,
    callback_private_data: *mut c_void,
    per_buffer_data: *mut c_void,
) -> BlockNumber {
    let scan: HeapScanDesc = callback_private_data as HeapScanDesc;

    let _ = (stream, per_buffer_data);

    Assert!(ScanDirectionIsForward((*scan).rs_dir));
    Assert!(!(*scan).rs_base.rs_parallel.is_null());

    if unlikely(!(*scan).rs_inited) {
        /* parallel scan */
        table_block_parallelscan_startblock_init(
            (*scan).rs_base.rs_rd,
            (*scan).rs_parallelworkerdata,
            (*scan).rs_base.rs_parallel as ParallelBlockTableScanDesc,
            (*scan).rs_startblock,
            (*scan).rs_numblocks,
        );

        /* may return InvalidBlockNumber if there are no more blocks */
        (*scan).rs_prefetch_block = table_block_parallelscan_nextpage(
            (*scan).rs_base.rs_rd,
            (*scan).rs_parallelworkerdata,
            (*scan).rs_base.rs_parallel as ParallelBlockTableScanDesc,
        );
        (*scan).rs_inited = true;
    } else {
        (*scan).rs_prefetch_block = table_block_parallelscan_nextpage(
            (*scan).rs_base.rs_rd,
            (*scan).rs_parallelworkerdata,
            (*scan).rs_base.rs_parallel as ParallelBlockTableScanDesc,
        );
    }

    (*scan).rs_prefetch_block
}

/*
 * Streaming read API callback for serial sequential and TID range scans.
 * Returns the next block the caller wants from the read stream or
 * InvalidBlockNumber when done.
 */
unsafe extern "C" fn heap_scan_stream_read_next_serial(
    stream: *mut ReadStream,
    callback_private_data: *mut c_void,
    per_buffer_data: *mut c_void,
) -> BlockNumber {
    let scan: HeapScanDesc = callback_private_data as HeapScanDesc;

    let _ = (stream, per_buffer_data);

    if unlikely(!(*scan).rs_inited) {
        (*scan).rs_prefetch_block = heapgettup_initial_block(scan, (*scan).rs_dir);
        (*scan).rs_inited = true;
    } else {
        (*scan).rs_prefetch_block =
            heapgettup_advance_block(scan, (*scan).rs_prefetch_block, (*scan).rs_dir);
    }

    (*scan).rs_prefetch_block
}

/*
 * Read stream API callback for bitmap heap scans.
 * Returns the next block the caller wants from the read stream or
 * InvalidBlockNumber when done.
 */
unsafe extern "C" fn bitmapheap_stream_read_next(
    pgsr: *mut ReadStream,
    private_data: *mut c_void,
    per_buffer_data: *mut c_void,
) -> BlockNumber {
    let tbmres: *mut TBMIterateResult = per_buffer_data as *mut TBMIterateResult;
    let bscan: BitmapHeapScanDesc = private_data as BitmapHeapScanDesc;
    let hscan: HeapScanDesc = bscan as HeapScanDesc;
    let sscan: TableScanDesc = &raw mut (*hscan).rs_base;

    let _ = pgsr;

    loop {
        CHECK_FOR_INTERRUPTS();

        /* no more entries in the bitmap */
        if !tbm_iterate(&raw mut (*sscan).st.rs_tbmiterator, tbmres) {
            return InvalidBlockNumber;
        }

        /*
         * Ignore any claimed entries past what we think is the end of the
         * relation. It may have been extended after the start of our scan (we
         * only hold an AccessShareLock, and it could be inserts from this
         * backend).  We don't take this optimization in SERIALIZABLE
         * isolation though, as we need to examine all invisible tuples
         * reachable by the index.
         */
        if !IsolationIsSerializable() && (*tbmres).blockno >= (*hscan).rs_nblocks {
            continue;
        }

        return (*tbmres).blockno;
    }

    /* not reachable */
    /* Assert(false); */
}

/* ----------------
 *		initscan - scan code common to heap_beginscan and heap_rescan
 * ----------------
 */
unsafe fn initscan(scan: HeapScanDesc, key: ScanKey, keep_startblock: bool) {
    let mut bpscan: ParallelBlockTableScanDesc = null_mut();
    let allow_strat: bool;
    let allow_sync: bool;

    /*
     * Determine the number of blocks we have to scan.
     *
     * It is sufficient to do this once at scan start, since any tuples added
     * while the scan is in progress will be invisible to my snapshot anyway.
     * (That is not true when using a non-MVCC snapshot.  However, we couldn't
     * guarantee to return tuples added after scan start anyway, since they
     * might go into pages we already scanned.  To guarantee consistent
     * results for a non-MVCC snapshot, the caller must hold some higher-level
     * lock that ensures the interesting tuple(s) won't change.)
     */
    if !(*scan).rs_base.rs_parallel.is_null() {
        bpscan = (*scan).rs_base.rs_parallel as ParallelBlockTableScanDesc;
        (*scan).rs_nblocks = (*bpscan).phs_nblocks;
    } else {
        (*scan).rs_nblocks = RelationGetNumberOfBlocks((*scan).rs_base.rs_rd);
    }
    /* the C's initial NULL is never read */
    let _ = bpscan;

    /*
     * If the table is large relative to NBuffers, use a bulk-read access
     * strategy and enable synchronized scanning (see syncscan.c).  Although
     * the thresholds for these features could be different, we make them the
     * same so that there are only two behaviors to tune rather than four.
     * (However, some callers need to be able to disable one or both of these
     * behaviors, independently of the size of the table; also there is a GUC
     * variable that can disable synchronized scanning.)
     *
     * Note that table_block_parallelscan_initialize has a very similar test;
     * if you change this, consider changing that one, too.
     */
    /* uint32 > int: the int is converted to uint32 */
    if !RelationUsesLocalBuffers((*scan).rs_base.rs_rd)
        && (*scan).rs_nblocks > (NBuffers / 4) as BlockNumber
    {
        allow_strat = ((*scan).rs_base.rs_flags & SO_ALLOW_STRAT as uint32) != 0;
        allow_sync = ((*scan).rs_base.rs_flags & SO_ALLOW_SYNC as uint32) != 0;
    } else {
        allow_sync = false;
        allow_strat = allow_sync;
    }

    if allow_strat {
        /* During a rescan, keep the previous strategy object. */
        if (*scan).rs_strategy.is_null() {
            (*scan).rs_strategy = GetAccessStrategy(BAS_BULKREAD);
        }
    } else {
        if !(*scan).rs_strategy.is_null() {
            FreeAccessStrategy((*scan).rs_strategy);
        }
        (*scan).rs_strategy = null_mut();
    }

    if !(*scan).rs_base.rs_parallel.is_null() {
        /* For parallel scan, believe whatever ParallelTableScanDesc says. */
        if (*(*scan).rs_base.rs_parallel).phs_syncscan {
            (*scan).rs_base.rs_flags |= SO_ALLOW_SYNC as uint32;
        } else {
            (*scan).rs_base.rs_flags &= !(SO_ALLOW_SYNC as uint32);
        }

        /*
         * If not rescanning, initialize the startblock.  Finding the actual
         * start location is done in table_block_parallelscan_startblock_init,
         * based on whether an alternative start location has been set with
         * heap_setscanlimits, or using the syncscan location, when syncscan
         * is enabled.
         */
        if !keep_startblock {
            (*scan).rs_startblock = InvalidBlockNumber;
        }
    } else if keep_startblock {
        /*
         * When rescanning, we want to keep the previous startblock
         * setting, so that rewinding a cursor doesn't generate surprising
         * results.  Reset the active syncscan setting, though.
         */
        if allow_sync && synchronize_seqscans {
            (*scan).rs_base.rs_flags |= SO_ALLOW_SYNC as uint32;
        } else {
            (*scan).rs_base.rs_flags &= !(SO_ALLOW_SYNC as uint32);
        }
    } else if allow_sync && synchronize_seqscans {
        (*scan).rs_base.rs_flags |= SO_ALLOW_SYNC as uint32;
        (*scan).rs_startblock = ss_get_location((*scan).rs_base.rs_rd, (*scan).rs_nblocks);
    } else {
        (*scan).rs_base.rs_flags &= !(SO_ALLOW_SYNC as uint32);
        (*scan).rs_startblock = 0;
    }

    (*scan).rs_numblocks = InvalidBlockNumber;
    (*scan).rs_inited = false;
    (*scan).rs_ctup.t_data = null_mut();
    ItemPointerSetInvalid(&raw mut (*scan).rs_ctup.t_self);
    (*scan).rs_cbuf = InvalidBuffer;
    (*scan).rs_cblock = InvalidBlockNumber;
    (*scan).rs_ntuples = 0;
    (*scan).rs_cindex = 0;

    /*
     * Initialize to ForwardScanDirection because it is most common and
     * because heap scans go forward before going backward (e.g. CURSORs).
     */
    (*scan).rs_dir = ForwardScanDirection;
    (*scan).rs_prefetch_block = InvalidBlockNumber;

    /* page-at-a-time fields are always invalid when not rs_inited */

    /*
     * copy the scan key, if appropriate
     */
    if !key.is_null() && (*scan).rs_base.rs_nkeys > 0 {
        memcpy(
            (*scan).rs_base.rs_key as *mut c_void,
            key as *const c_void,
            ((*scan).rs_base.rs_nkeys as usize).wrapping_mul(size_of::<ScanKeyData>()),
        );
    }

    /*
     * Currently, we only have a stats counter for sequential heap scans (but
     * e.g for bitmap scans the underlying bitmap index scans will be counted,
     * and for sample scans we update stats for tuple fetches).
     */
    if ((*scan).rs_base.rs_flags & SO_TYPE_SEQSCAN as uint32) != 0 {
        pgstat_count_heap_scan((*scan).rs_base.rs_rd);
    }
}

/*
 * heap_setscanlimits - restrict range of a heapscan
 *
 * startBlk is the page to start at
 * numBlks is number of pages to scan (InvalidBlockNumber means "all")
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_setscanlimits(
    sscan: TableScanDesc,
    startBlk: BlockNumber,
    numBlks: BlockNumber,
) {
    let scan: HeapScanDesc = sscan as HeapScanDesc;

    Assert!(!(*scan).rs_inited); /* else too late to change */
    /* else rs_startblock is significant */
    Assert!(((*scan).rs_base.rs_flags & SO_ALLOW_SYNC as uint32) == 0);

    /* Check startBlk is valid (but allow case of zero blocks...) */
    Assert!(startBlk == 0 || startBlk < (*scan).rs_nblocks);

    (*scan).rs_startblock = startBlk;
    (*scan).rs_numblocks = numBlks;
}

/*
 * Per-tuple loop for heap_prepare_pagescan(). Pulled out so it can be called
 * multiple times, with constant arguments for all_visible,
 * check_serializable.
 */
#[allow(clippy::too_many_arguments)]
#[inline(always)] /* pg_always_inline */
unsafe fn page_collect_tuples(
    scan: HeapScanDesc,
    snapshot: Snapshot,
    page: Page,
    buffer: Buffer,
    block: BlockNumber,
    lines: c_int,
    all_visible: bool,
    check_serializable: bool,
) -> c_int {
    let relid: Oid = RelationGetRelid((*scan).rs_base.rs_rd);
    let mut ntup: c_int = 0;
    /* "= 0" in the C; both paths below assign it before it is read */
    let nvis: c_int;
    /* uninitialized in the C; written before it is read */
    let mut batchmvcc: MaybeUninit<BatchMVCCState> = MaybeUninit::uninit();
    let batchmvcc_p: *mut BatchMVCCState = batchmvcc.as_mut_ptr();
    /* batchmvcc.tuples, batchmvcc.visible and scan->rs_vistuples, as arrays */
    let tuples: *mut HeapTupleData = (&raw mut (*batchmvcc_p).tuples).cast::<HeapTupleData>();
    let visible: *mut bool = (&raw mut (*batchmvcc_p).visible).cast::<bool>();
    let rs_vistuples: *mut OffsetNumber = (&raw mut (*scan).rs_vistuples).cast::<OffsetNumber>();

    /* page at a time should have been disabled otherwise */
    Assert!(IsMVCCSnapshot(snapshot));

    /* first find all tuples on the page */
    /* lineoff is bounded by the line pointers that fit on one page */
    let mut lineoff: OffsetNumber = FirstOffsetNumber;
    while lineoff as c_int <= lines {
        let lpp: ItemId = PageGetItemId(page, lineoff);
        let tup: HeapTuple;

        if unlikely(!ItemIdIsNormal(lpp)) {
            lineoff += 1;
            continue;
        }

        /*
         * If the page is not all-visible or we need to check serializability,
         * maintain enough state to be able to refind the tuple efficiently,
         * without again first needing to fetch the item and then via that the
         * tuple.
         */
        if !all_visible || check_serializable {
            /* &batchmvcc.tuples[ntup]: no bounds check, as in the C */
            tup = tuples.wrapping_add(ntup as usize);

            (*tup).t_data = PageGetItem(page, lpp) as HeapTupleHeader;
            (*tup).t_len = ItemIdGetLength(lpp) as uint32;
            (*tup).t_tableOid = relid;
            ItemPointerSet(&raw mut (*tup).t_self, block, lineoff);
        }

        /*
         * If the page is all visible, these fields otherwise won't be
         * populated in loop below.
         */
        if all_visible {
            if check_serializable {
                *visible.wrapping_add(ntup as usize) = true;
            }
            *rs_vistuples.wrapping_add(ntup as usize) = lineoff;
        }

        ntup += 1;
        lineoff += 1;
    }

    Assert!(ntup <= MaxHeapTuplesPerPage);

    /*
     * Unless the page is all visible, test visibility for all tuples one go.
     * That is considerably more efficient than calling
     * HeapTupleSatisfiesMVCC() one-by-one.
     */
    if all_visible {
        nvis = ntup;
    } else {
        nvis = HeapTupleSatisfiesMVCCBatch(snapshot, buffer, ntup, batchmvcc_p, rs_vistuples);
    }

    /*
     * So far we don't have batch API for testing serializabilty, so do so
     * one-by-one.
     */
    if check_serializable {
        let mut i: c_int = 0;
        while i < ntup {
            HeapCheckForSerializableConflictOut(
                *visible.wrapping_add(i as usize),
                (*scan).rs_base.rs_rd,
                tuples.wrapping_add(i as usize),
                buffer,
                snapshot,
            );
            i += 1;
        }
    }

    nvis
}

/*
 * heap_prepare_pagescan - Prepare current scan page to be scanned in pagemode
 *
 * Preparation currently consists of 1. prune the scan's rs_cbuf page, and 2.
 * fill the rs_vistuples[] array with the OffsetNumbers of visible tuples.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_prepare_pagescan(sscan: TableScanDesc) {
    let scan: HeapScanDesc = sscan as HeapScanDesc;
    let buffer: Buffer = (*scan).rs_cbuf;
    let block: BlockNumber = (*scan).rs_cblock;
    let snapshot: Snapshot;
    let page: Page;
    let lines: c_int;
    let all_visible: bool;
    let check_serializable: bool;

    Assert!(BufferGetBlockNumber(buffer) == block);

    /* ensure we're not accidentally being used when not in pagemode */
    Assert!(((*scan).rs_base.rs_flags & SO_ALLOW_PAGEMODE as uint32) != 0);
    snapshot = (*scan).rs_base.rs_snapshot;

    /*
     * Prune and repair fragmentation for the whole page, if possible.
     */
    heap_page_prune_opt(
        (*scan).rs_base.rs_rd,
        buffer,
        &raw mut (*scan).rs_vmbuffer,
        ((*sscan).rs_flags & SO_HINT_REL_READ_ONLY as uint32) != 0,
    );

    /*
     * We must hold share lock on the buffer content while examining tuple
     * visibility.  Afterwards, however, the tuples we have found to be
     * visible are guaranteed good as long as we hold the buffer pin.
     */
    LockBuffer(buffer, BUFFER_LOCK_SHARE);

    page = BufferGetPage(buffer);
    lines = PageGetMaxOffsetNumber(page) as c_int;

    /*
     * If the all-visible flag indicates that all tuples on the page are
     * visible to everyone, we can skip the per-tuple visibility tests.
     *
     * Note: In hot standby, a tuple that's already visible to all
     * transactions on the primary might still be invisible to a read-only
     * transaction in the standby. We partly handle this problem by tracking
     * the minimum xmin of visible tuples as the cut-off XID while marking a
     * page all-visible on the primary and WAL log that along with the
     * visibility map SET operation. In hot standby, we wait for (or abort)
     * all transactions that can potentially may not see one or more tuples on
     * the page. That's how index-only scans work fine in hot standby. A
     * crucial difference between index-only scans and heap scans is that the
     * index-only scan completely relies on the visibility map where as heap
     * scan looks at the page-level PD_ALL_VISIBLE flag. We are not sure if
     * the page-level flag can be trusted in the same way, because it might
     * get propagated somehow without being explicitly WAL-logged, e.g. via a
     * full page write. Until we can prove that beyond doubt, let's check each
     * tuple for visibility the hard way.
     */
    all_visible = PageIsAllVisible(page) && !(*snapshot).takenDuringRecovery;
    check_serializable = CheckForSerializableConflictOutNeeded((*scan).rs_base.rs_rd, snapshot);

    /*
     * We call page_collect_tuples() with constant arguments, to get the
     * compiler to constant fold the constant arguments. Separate calls with
     * constant arguments, rather than variables, are needed on several
     * compilers to actually perform constant folding.
     */
    /* each result is an int assigned to the uint32 rs_ntuples */
    if likely(all_visible) {
        if likely(!check_serializable) {
            (*scan).rs_ntuples =
                page_collect_tuples(scan, snapshot, page, buffer, block, lines, true, false)
                    as uint32;
        } else {
            (*scan).rs_ntuples =
                page_collect_tuples(scan, snapshot, page, buffer, block, lines, true, true)
                    as uint32;
        }
    } else if likely(!check_serializable) {
        (*scan).rs_ntuples =
            page_collect_tuples(scan, snapshot, page, buffer, block, lines, false, false) as uint32;
    } else {
        (*scan).rs_ntuples =
            page_collect_tuples(scan, snapshot, page, buffer, block, lines, false, true) as uint32;
    }

    LockBuffer(buffer, BUFFER_LOCK_UNLOCK);
}

/*
 * heap_fetch_next_buffer - read and pin the next block from MAIN_FORKNUM.
 *
 * Read the next block of the scan relation from the read stream and save it
 * in the scan descriptor.  It is already pinned.
 */
#[inline]
unsafe fn heap_fetch_next_buffer(scan: HeapScanDesc, dir: ScanDirection) {
    Assert!(!(*scan).rs_read_stream.is_null());

    /* release previous scan buffer, if any */
    if BufferIsValid((*scan).rs_cbuf) {
        ReleaseBuffer((*scan).rs_cbuf);
        (*scan).rs_cbuf = InvalidBuffer;
    }

    /*
     * Be sure to check for interrupts at least once per page.  Checks at
     * higher code levels won't be able to stop a seqscan that encounters many
     * pages' worth of consecutive dead tuples.
     */
    CHECK_FOR_INTERRUPTS();

    /*
     * If the scan direction is changing, reset the prefetch block to the
     * current block. Otherwise, we will incorrectly prefetch the blocks
     * between the prefetch block and the current block again before
     * prefetching blocks in the new, correct scan direction.
     */
    if unlikely((*scan).rs_dir != dir) {
        (*scan).rs_prefetch_block = (*scan).rs_cblock;
        read_stream_reset((*scan).rs_read_stream);
    }

    (*scan).rs_dir = dir;

    (*scan).rs_cbuf = read_stream_next_buffer((*scan).rs_read_stream, null_mut());
    if BufferIsValid((*scan).rs_cbuf) {
        (*scan).rs_cblock = BufferGetBlockNumber((*scan).rs_cbuf);
    }
}

/*
 * heapgettup_initial_block - return the first BlockNumber to scan
 *
 * Returns InvalidBlockNumber when there are no blocks to scan.  This can
 * occur with empty tables and in parallel scans when parallel workers get all
 * of the pages before we can get a chance to get our first page.
 */
#[inline(never)] /* pg_noinline */
unsafe fn heapgettup_initial_block(scan: HeapScanDesc, dir: ScanDirection) -> BlockNumber {
    Assert!(!(*scan).rs_inited);
    Assert!((*scan).rs_base.rs_parallel.is_null());

    /* When there are no pages to scan, return InvalidBlockNumber */
    if (*scan).rs_nblocks == 0 || (*scan).rs_numblocks == 0 {
        return InvalidBlockNumber;
    }

    if ScanDirectionIsForward(dir) {
        (*scan).rs_startblock
    } else {
        /*
         * Disable reporting to syncscan logic in a backwards scan; it's not
         * very likely anyone else is doing the same thing at the same time,
         * and much more likely that we'll just bollix things for forward
         * scanners.
         */
        (*scan).rs_base.rs_flags &= !(SO_ALLOW_SYNC as uint32);

        /*
         * Start from last page of the scan.  Ensure we take into account
         * rs_numblocks if it's been adjusted by heap_setscanlimits().
         */
        if (*scan).rs_numblocks != InvalidBlockNumber {
            /* uint32 arithmetic, wrapping as in the C; rs_nblocks is not 0 here */
            return (*scan)
                .rs_startblock
                .wrapping_add((*scan).rs_numblocks)
                .wrapping_sub(1)
                % (*scan).rs_nblocks;
        }

        if (*scan).rs_startblock > 0 {
            return (*scan).rs_startblock - 1;
        }

        (*scan).rs_nblocks - 1
    }
}

/*
 * heapgettup_start_page - helper function for heapgettup()
 *
 * Return the next page to scan based on the scan->rs_cbuf and set *linesleft
 * to the number of tuples on this page.  Also set *lineoff to the first
 * offset to scan with forward scans getting the first offset and backward
 * getting the final offset on the page.
 */
unsafe fn heapgettup_start_page(
    scan: HeapScanDesc,
    dir: ScanDirection,
    linesleft: *mut c_int,
    lineoff: *mut OffsetNumber,
) -> Page {
    let page: Page;

    Assert!((*scan).rs_inited);
    Assert!(BufferIsValid((*scan).rs_cbuf));

    /* Caller is responsible for ensuring buffer is locked if needed */
    page = BufferGetPage((*scan).rs_cbuf);

    /* int arithmetic on two OffsetNumbers: cannot overflow */
    *linesleft = PageGetMaxOffsetNumber(page) as c_int - FirstOffsetNumber as c_int + 1;

    if ScanDirectionIsForward(dir) {
        *lineoff = FirstOffsetNumber;
    } else {
        *lineoff = (*linesleft) as OffsetNumber;
    }

    /* lineoff now references the physically previous or next tid */
    page
}

/*
 * heapgettup_continue_page - helper function for heapgettup()
 *
 * Return the next page to scan based on the scan->rs_cbuf and set *linesleft
 * to the number of tuples left to scan on this page.  Also set *lineoff to
 * the next offset to scan according to the ScanDirection in 'dir'.
 */
#[inline]
unsafe fn heapgettup_continue_page(
    scan: HeapScanDesc,
    dir: ScanDirection,
    linesleft: *mut c_int,
    lineoff: *mut OffsetNumber,
) -> Page {
    let page: Page;

    Assert!((*scan).rs_inited);
    Assert!(BufferIsValid((*scan).rs_cbuf));

    /* Caller is responsible for ensuring buffer is locked if needed */
    page = BufferGetPage((*scan).rs_cbuf);

    if ScanDirectionIsForward(dir) {
        *lineoff = OffsetNumberNext((*scan).rs_coffset);
        /* int arithmetic on two OffsetNumbers: cannot overflow */
        *linesleft = PageGetMaxOffsetNumber(page) as c_int - (*lineoff) as c_int + 1;
    } else {
        /*
         * The previous returned tuple may have been vacuumed since the
         * previous scan when we use a non-MVCC snapshot, so we must
         * re-establish the lineoff <= PageGetMaxOffsetNumber(page) invariant
         */
        *lineoff = Min(
            PageGetMaxOffsetNumber(page),
            OffsetNumberPrev((*scan).rs_coffset),
        );
        *linesleft = *lineoff as c_int;
    }

    /* lineoff now references the physically previous or next tid */
    page
}

/*
 * heapgettup_advance_block - helper for heap_fetch_next_buffer()
 *
 * Given the current block number, the scan direction, and various information
 * contained in the scan descriptor, calculate the BlockNumber to scan next
 * and return it.  If there are no further blocks to scan, return
 * InvalidBlockNumber to indicate this fact to the caller.
 *
 * This should not be called to determine the initial block number -- only for
 * subsequent blocks.
 *
 * This also adjusts rs_numblocks when a limit has been imposed by
 * heap_setscanlimits().
 */
#[inline]
unsafe fn heapgettup_advance_block(
    scan: HeapScanDesc,
    mut block: BlockNumber,
    dir: ScanDirection,
) -> BlockNumber {
    Assert!((*scan).rs_base.rs_parallel.is_null());

    if likely(ScanDirectionIsForward(dir)) {
        block = block.wrapping_add(1);

        /* wrap back to the start of the heap */
        if block >= (*scan).rs_nblocks {
            block = 0;
        }

        /*
         * Report our new scan position for synchronization purposes. We don't
         * do that when moving backwards, however. That would just mess up any
         * other forward-moving scanners.
         *
         * Note: we do this before checking for end of scan so that the final
         * state of the position hint is back at the start of the rel.  That's
         * not strictly necessary, but otherwise when you run the same query
         * multiple times the starting position would shift a little bit
         * backwards on every invocation, which is confusing. We don't
         * guarantee any specific ordering in general, though.
         */
        if ((*scan).rs_base.rs_flags & SO_ALLOW_SYNC as uint32) != 0 {
            ss_report_location((*scan).rs_base.rs_rd, block);
        }

        /* we're done if we're back at where we started */
        if block == (*scan).rs_startblock {
            return InvalidBlockNumber;
        }

        /* check if the limit imposed by heap_setscanlimits() is met */
        if (*scan).rs_numblocks != InvalidBlockNumber {
            let endblock: BlockNumber;

            /* uint32 arithmetic, wrapping as in the C */
            endblock =
                (*scan).rs_startblock.wrapping_add((*scan).rs_numblocks) % (*scan).rs_nblocks;
            if block == endblock {
                return InvalidBlockNumber;
            }
        }

        block
    } else {
        /*
         * We're done if the last block is the start position.  No need to
         * check if rs_numblocks was set by heap_setscanlimits() as that only
         * changes the end block.  The start block is the same with or without
         * scan limits.
         */
        if block == (*scan).rs_startblock {
            return InvalidBlockNumber;
        }

        /* wrap to the end of the heap when the last page was page 0 */
        if block == 0 {
            block = (*scan).rs_nblocks;
        }

        block = block.wrapping_sub(1);

        block
    }
}

/* ----------------
 *		heapgettup - fetch next heap tuple
 *
 *		Initialize the scan if not already done; then advance to the next
 *		tuple as indicated by "dir"; return the next tuple in scan->rs_ctup,
 *		or set scan->rs_ctup.t_data = NULL if no more tuples.
 *
 * Note: the reason nkeys/key are passed separately, even though they are
 * kept in the scan descriptor, is that the caller may not want us to check
 * the scankeys.
 *
 * Note: when we fall off the end of the scan in either direction, we
 * reset rs_inited.  This means that a further request with the same
 * scan direction will restart the scan, which is a bit odd, but a
 * request with the opposite scan direction will start a fresh scan
 * in the proper direction.  The latter is required behavior for cursors,
 * while the former case is generally undefined behavior in Postgres
 * so we don't care too much.
 * ----------------
 */
unsafe fn heapgettup(scan: HeapScanDesc, dir: ScanDirection, nkeys: c_int, key: ScanKey) {
    let tuple: HeapTuple = &raw mut (*scan).rs_ctup;
    let mut page: Page = null_mut();
    let mut lineoff: OffsetNumber = 0;
    let mut linesleft: c_int = 0;
    /* set where the C jumps to continue_page, inside the loop */
    let mut goto_continue_page: bool = false;

    if likely((*scan).rs_inited) {
        /* continue from previously returned page/tuple */
        LockBuffer((*scan).rs_cbuf, BUFFER_LOCK_SHARE);
        page = heapgettup_continue_page(scan, dir, &raw mut linesleft, &raw mut lineoff);
        /* goto continue_page; */
        goto_continue_page = true;
    }

    /*
     * advance the scan until we find a qualifying tuple or run out of stuff
     * to scan
     */
    loop {
        if !goto_continue_page {
            heap_fetch_next_buffer(scan, dir);

            /* did we run out of blocks to scan? */
            if !BufferIsValid((*scan).rs_cbuf) {
                break;
            }

            Assert!(BufferGetBlockNumber((*scan).rs_cbuf) == (*scan).rs_cblock);

            LockBuffer((*scan).rs_cbuf, BUFFER_LOCK_SHARE);
            page = heapgettup_start_page(scan, dir, &raw mut linesleft, &raw mut lineoff);
        }
        goto_continue_page = false;
        /* continue_page: */

        /*
         * Only continue scanning the page while we have lines left.
         *
         * Note that this protects us from accessing line pointers past
         * PageGetMaxOffsetNumber(); both for forward scans when we resume the
         * table scan, and for when we start scanning a new page.
         */
        /*
         * for (; linesleft > 0; linesleft--, lineoff += dir): lineoff is an
         * OffsetNumber and dir is -1, 0 or 1, so the int sum cannot overflow;
         * it is converted back to OffsetNumber as the C's assignment does.
         */
        while linesleft > 0 {
            let visible: bool;
            let lpp: ItemId = PageGetItemId(page, lineoff);

            if !ItemIdIsNormal(lpp) {
                linesleft -= 1;
                lineoff = (lineoff as c_int + dir) as OffsetNumber;
                continue;
            }

            (*tuple).t_data = PageGetItem(page, lpp) as HeapTupleHeader;
            (*tuple).t_len = ItemIdGetLength(lpp) as uint32;
            ItemPointerSet(&raw mut (*tuple).t_self, (*scan).rs_cblock, lineoff);

            visible =
                HeapTupleSatisfiesVisibility(tuple, (*scan).rs_base.rs_snapshot, (*scan).rs_cbuf);

            HeapCheckForSerializableConflictOut(
                visible,
                (*scan).rs_base.rs_rd,
                tuple,
                (*scan).rs_cbuf,
                (*scan).rs_base.rs_snapshot,
            );

            /* skip tuples not visible to this snapshot */
            if !visible {
                linesleft -= 1;
                lineoff = (lineoff as c_int + dir) as OffsetNumber;
                continue;
            }

            /* skip any tuples that don't match the scan key */
            if !key.is_null()
                && !HeapKeyTest(tuple, RelationGetDescr((*scan).rs_base.rs_rd), nkeys, key)
            {
                linesleft -= 1;
                lineoff = (lineoff as c_int + dir) as OffsetNumber;
                continue;
            }

            LockBuffer((*scan).rs_cbuf, BUFFER_LOCK_UNLOCK);
            (*scan).rs_coffset = lineoff;
            return;
        }

        /*
         * if we get here, it means we've exhausted the items on this page and
         * it's time to move to the next.
         */
        LockBuffer((*scan).rs_cbuf, BUFFER_LOCK_UNLOCK);
    }

    /* end of scan */
    if BufferIsValid((*scan).rs_cbuf) {
        ReleaseBuffer((*scan).rs_cbuf);
    }

    (*scan).rs_cbuf = InvalidBuffer;
    (*scan).rs_cblock = InvalidBlockNumber;
    (*scan).rs_prefetch_block = InvalidBlockNumber;
    (*tuple).t_data = null_mut();
    (*scan).rs_inited = false;
}

/* ----------------
 *		heapgettup_pagemode - fetch next heap tuple in page-at-a-time mode
 *
 *		Same API as heapgettup, but used in page-at-a-time mode
 *
 * The internal logic is much the same as heapgettup's too, but there are some
 * differences: we do not take the buffer content lock (that only needs to
 * happen inside heap_prepare_pagescan), and we iterate through just the
 * tuples listed in rs_vistuples[] rather than all tuples on the page.  Notice
 * that lineindex is 0-based, where the corresponding loop variable lineoff in
 * heapgettup is 1-based.
 * ----------------
 */
#[inline(always)]
unsafe fn heapgettup_pagemode_next_on_page(
    scan: HeapScanDesc,
    dir: ScanDirection,
    key: ScanKey,
) -> bool {
    /*
     * PERF: the common case of heapgettup_pagemode(), done inline in
     * heap_getnextslot() before the full function is called: a forward scan
     * without scan keys that already has a page, whose next visible tuple is
     * on that page.  19.0 takes the same path through heapgettup_pagemode()
     * ("continue from previously returned page/tuple", then one turn of the
     * in-page loop, which returns at once as key is NULL): the same
     * lineindex and linesleft, the same fields of rs_ctup set (the block
     * number of t_self was set when the page was read), the same
     * rs_cindex.  When this returns false nothing was changed, and
     * heapgettup_pagemode() is called as 19.0 does.
     */
    if !(*scan).rs_inited || dir != ForwardScanDirection || !key.is_null() {
        return false;
    }
    let lineindex: uint32 = (*scan).rs_cindex.wrapping_add(1);
    /* linesleft = rs_ntuples - lineindex, as uint32: test linesleft > 0 */
    if (*scan).rs_ntuples.wrapping_sub(lineindex) == 0 {
        return false;
    }

    let tuple: HeapTuple = &raw mut (*scan).rs_ctup;
    let page: Page = BufferGetPage((*scan).rs_cbuf);
    let rs_vistuples: *mut OffsetNumber = (&raw mut (*scan).rs_vistuples).cast::<OffsetNumber>();

    Assert!(lineindex < (*scan).rs_ntuples);
    let lineoff: OffsetNumber = *rs_vistuples.wrapping_add(lineindex as usize);
    let lpp: ItemId = PageGetItemId(page, lineoff);
    Assert!(ItemIdIsNormal(lpp));

    (*tuple).t_data = PageGetItem(page, lpp) as HeapTupleHeader;
    (*tuple).t_len = ItemIdGetLength(lpp) as uint32;
    ItemPointerSetOffsetNumber(&raw mut (*tuple).t_self, lineoff);

    (*scan).rs_cindex = lineindex;
    true
}

unsafe fn heapgettup_pagemode(scan: HeapScanDesc, dir: ScanDirection, nkeys: c_int, key: ScanKey) {
    let tuple: HeapTuple = &raw mut (*scan).rs_ctup;
    let mut page: Page = null_mut();
    let mut lineindex: uint32 = 0;
    let mut linesleft: uint32 = 0;
    /* set where the C jumps to continue_page, inside the loop */
    let mut goto_continue_page: bool = false;
    /* scan->rs_vistuples, as an array */
    let rs_vistuples: *mut OffsetNumber = (&raw mut (*scan).rs_vistuples).cast::<OffsetNumber>();

    /*
     * uint32 arithmetic with an int dir: dir is converted to uint32 and the
     * results wrap as in the C (lineindex goes below 0 at the end of a
     * backward page, where linesleft has reached 0).
     */
    if likely((*scan).rs_inited) {
        /* continue from previously returned page/tuple */
        page = BufferGetPage((*scan).rs_cbuf);

        lineindex = (*scan).rs_cindex.wrapping_add(dir as uint32);
        if ScanDirectionIsForward(dir) {
            linesleft = (*scan).rs_ntuples.wrapping_sub(lineindex);
        } else {
            linesleft = (*scan).rs_cindex;
        }
        /* lineindex now references the next or previous visible tid */

        /* goto continue_page; */
        goto_continue_page = true;
    }

    /*
     * advance the scan until we find a qualifying tuple or run out of stuff
     * to scan
     */
    loop {
        if !goto_continue_page {
            heap_fetch_next_buffer(scan, dir);

            /* did we run out of blocks to scan? */
            if !BufferIsValid((*scan).rs_cbuf) {
                break;
            }

            Assert!(BufferGetBlockNumber((*scan).rs_cbuf) == (*scan).rs_cblock);

            /* prune the page and determine visible tuple offsets */
            heap_prepare_pagescan(scan as TableScanDesc);
            page = BufferGetPage((*scan).rs_cbuf);
            linesleft = (*scan).rs_ntuples;
            lineindex = if ScanDirectionIsForward(dir) {
                0
            } else {
                linesleft.wrapping_sub(1)
            };

            /* block is the same for all tuples, set it once outside the loop */
            ItemPointerSetBlockNumber(&raw mut (*tuple).t_self, (*scan).rs_cblock);

            /* lineindex now references the next or previous visible tid */
        }
        goto_continue_page = false;
        /* continue_page: */

        /* for (; linesleft > 0; linesleft--, lineindex += dir) */
        while linesleft > 0 {
            let lpp: ItemId;
            let lineoff: OffsetNumber;

            Assert!(lineindex < (*scan).rs_ntuples);
            /* scan->rs_vistuples[lineindex]: no bounds check, as in the C */
            lineoff = *rs_vistuples.wrapping_add(lineindex as usize);
            lpp = PageGetItemId(page, lineoff);
            Assert!(ItemIdIsNormal(lpp));

            (*tuple).t_data = PageGetItem(page, lpp) as HeapTupleHeader;
            (*tuple).t_len = ItemIdGetLength(lpp) as uint32;
            ItemPointerSetOffsetNumber(&raw mut (*tuple).t_self, lineoff);

            /* skip any tuples that don't match the scan key */
            if !key.is_null()
                && !HeapKeyTest(tuple, RelationGetDescr((*scan).rs_base.rs_rd), nkeys, key)
            {
                linesleft -= 1;
                lineindex = lineindex.wrapping_add(dir as uint32);
                continue;
            }

            (*scan).rs_cindex = lineindex;
            return;
        }
    }

    /* end of scan */
    if BufferIsValid((*scan).rs_cbuf) {
        ReleaseBuffer((*scan).rs_cbuf);
    }
    (*scan).rs_cbuf = InvalidBuffer;
    (*scan).rs_cblock = InvalidBlockNumber;
    (*scan).rs_prefetch_block = InvalidBlockNumber;
    (*tuple).t_data = null_mut();
    (*scan).rs_inited = false;
}

/* ----------------------------------------------------------------
 *					 heap access method interface
 * ----------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_beginscan(
    relation: Relation,
    snapshot: Snapshot,
    nkeys: c_int,
    key: ScanKey,
    parallel_scan: ParallelTableScanDesc,
    flags: uint32,
) -> TableScanDesc {
    pg_func!(heap_beginscan);
    let scan: HeapScanDesc;

    /*
     * increment relation ref count while scanning relation
     *
     * This is just to make really sure the relcache entry won't go away while
     * the scan has a pointer to it.  Caller should be holding the rel open
     * anyway, so this is redundant in all normal scenarios...
     */
    RelationIncrementReferenceCount(relation);

    /*
     * allocate and initialize scan descriptor
     */
    if (flags & SO_TYPE_BITMAPSCAN as uint32) != 0 {
        let bscan: BitmapHeapScanDesc = palloc_object::<BitmapHeapScanDescData>();

        /*
         * Bitmap Heap scans do not have any fields that a normal Heap Scan
         * does not have, so no special initializations required here.
         */
        scan = bscan as HeapScanDesc;
    } else {
        scan = palloc_object::<HeapScanDescData>();
    }

    (*scan).rs_base.rs_rd = relation;
    (*scan).rs_base.rs_snapshot = snapshot;
    (*scan).rs_base.rs_nkeys = nkeys;
    (*scan).rs_base.rs_flags = flags;
    (*scan).rs_base.rs_parallel = parallel_scan;
    (*scan).rs_base.rs_instrument = null_mut();
    (*scan).rs_strategy = null_mut(); /* set in initscan */
    (*scan).rs_cbuf = InvalidBuffer;

    /*
     * Disable page-at-a-time mode if it's not a MVCC-safe snapshot.
     */
    if !(!snapshot.is_null() && IsMVCCSnapshot(snapshot)) {
        (*scan).rs_base.rs_flags &= !(SO_ALLOW_PAGEMODE as uint32);
    }

    /* Check that a historic snapshot is not used for non-catalog tables */
    if !snapshot.is_null()
        && IsHistoricMVCCSnapshot(snapshot)
        && !RelationIsAccessibleInLogicalDecoding(relation)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TRANSACTION_STATE),
            errmsg!(
                "cannot query non-catalog table \"%s\" during logical decoding",
                RelationGetRelationName(relation)
            )
        );
    }

    /*
     * For seqscan and sample scans in a serializable transaction, acquire a
     * predicate lock on the entire relation. This is required not only to
     * lock all the matching tuples, but also to conflict with new insertions
     * into the table. In an indexscan, we take page locks on the index pages
     * covering the range specified in the scan qual, but in a heap scan there
     * is nothing more fine-grained to lock. A bitmap scan is a different
     * story, there we have already scanned the index and locked the index
     * pages covering the predicate. But in that case we still have to lock
     * any matching heap tuples. For sample scan we could optimize the locking
     * to be at least page-level granularity, but we'd need to add per-tuple
     * locking for that.
     */
    if ((*scan).rs_base.rs_flags & (SO_TYPE_SEQSCAN | SO_TYPE_SAMPLESCAN) as uint32) != 0 {
        /*
         * Ensure a missing snapshot is noticed reliably, even if the
         * isolation mode means predicate locking isn't performed (and
         * therefore the snapshot isn't used here).
         */
        Assert!(!snapshot.is_null());
        PredicateLockRelation(relation, snapshot);
    }

    /* we only need to set this up once */
    (*scan).rs_ctup.t_tableOid = RelationGetRelid(relation);

    /*
     * Allocate memory to keep track of page allocation for parallel workers
     * when doing a parallel scan.
     */
    if !parallel_scan.is_null() {
        (*scan).rs_parallelworkerdata = palloc_object::<ParallelBlockTableScanWorkerData>();
    } else {
        (*scan).rs_parallelworkerdata = null_mut();
    }

    /*
     * we do this here instead of in initscan() because heap_rescan also calls
     * initscan() and we don't want to allocate memory again
     */
    if nkeys > 0 {
        (*scan).rs_base.rs_key = palloc_array::<ScanKeyData>(nkeys as Size);
    } else {
        (*scan).rs_base.rs_key = null_mut();
    }

    initscan(scan, key, false);

    (*scan).rs_read_stream = null_mut();

    /*
     * Set up a read stream for sequential scans and TID range scans. This
     * should be done after initscan() because initscan() allocates the
     * BufferAccessStrategy object passed to the read stream API.
     */
    if ((*scan).rs_base.rs_flags & SO_TYPE_SEQSCAN as uint32) != 0
        || ((*scan).rs_base.rs_flags & SO_TYPE_TIDRANGESCAN as uint32) != 0
    {
        let cb: ReadStreamBlockNumberCB;

        if !(*scan).rs_base.rs_parallel.is_null() {
            cb = Some(heap_scan_stream_read_next_parallel);
        } else {
            cb = Some(heap_scan_stream_read_next_serial);
        }

        /* ---
         * It is safe to use batchmode as the only locks taken by `cb`
         * are never taken while waiting for IO:
         * - SyncScanLock is used in the non-parallel case
         * - in the parallel case, only spinlocks and atomics are used
         * ---
         */
        (*scan).rs_read_stream = read_stream_begin_relation(
            READ_STREAM_SEQUENTIAL | READ_STREAM_USE_BATCHING,
            (*scan).rs_strategy,
            (*scan).rs_base.rs_rd,
            MAIN_FORKNUM,
            cb,
            scan as *mut c_void,
            0,
        );
    } else if ((*scan).rs_base.rs_flags & SO_TYPE_BITMAPSCAN as uint32) != 0 {
        (*scan).rs_read_stream = read_stream_begin_relation(
            READ_STREAM_DEFAULT | READ_STREAM_USE_BATCHING,
            (*scan).rs_strategy,
            (*scan).rs_base.rs_rd,
            MAIN_FORKNUM,
            Some(bitmapheap_stream_read_next),
            scan as *mut c_void,
            size_of::<TBMIterateResult>(),
        );
    }

    /* enable read stream instrumentation */
    if (flags & SO_SCAN_INSTRUMENT as uint32) != 0 && !(*scan).rs_read_stream.is_null() {
        (*scan).rs_base.rs_instrument = palloc0_object::<TableScanInstrumentation>();
        read_stream_enable_stats(
            (*scan).rs_read_stream,
            &raw mut (*(*scan).rs_base.rs_instrument).io,
        );
    }

    (*scan).rs_vmbuffer = InvalidBuffer;

    scan as TableScanDesc
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_rescan(
    sscan: TableScanDesc,
    key: ScanKey,
    set_params: bool,
    allow_strat: bool,
    allow_sync: bool,
    allow_pagemode: bool,
) {
    let scan: HeapScanDesc = sscan as HeapScanDesc;

    if set_params {
        if allow_strat {
            (*scan).rs_base.rs_flags |= SO_ALLOW_STRAT as uint32;
        } else {
            (*scan).rs_base.rs_flags &= !(SO_ALLOW_STRAT as uint32);
        }

        if allow_sync {
            (*scan).rs_base.rs_flags |= SO_ALLOW_SYNC as uint32;
        } else {
            (*scan).rs_base.rs_flags &= !(SO_ALLOW_SYNC as uint32);
        }

        if allow_pagemode
            && !(*scan).rs_base.rs_snapshot.is_null()
            && IsMVCCSnapshot((*scan).rs_base.rs_snapshot)
        {
            (*scan).rs_base.rs_flags |= SO_ALLOW_PAGEMODE as uint32;
        } else {
            (*scan).rs_base.rs_flags &= !(SO_ALLOW_PAGEMODE as uint32);
        }
    }

    /*
     * unpin scan buffers
     */
    if BufferIsValid((*scan).rs_cbuf) {
        ReleaseBuffer((*scan).rs_cbuf);
        (*scan).rs_cbuf = InvalidBuffer;
    }

    if BufferIsValid((*scan).rs_vmbuffer) {
        ReleaseBuffer((*scan).rs_vmbuffer);
        (*scan).rs_vmbuffer = InvalidBuffer;
    }

    /*
     * SO_TYPE_BITMAPSCAN would be cleaned up here, but it does not hold any
     * additional data vs a normal HeapScan
     */

    /*
     * The read stream is reset on rescan. This must be done before
     * initscan(), as some state referred to by read_stream_reset() is reset
     * in initscan().
     */
    if !(*scan).rs_read_stream.is_null() {
        read_stream_reset((*scan).rs_read_stream);
    }

    /*
     * reinitialize scan descriptor
     */
    initscan(scan, key, true);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_endscan(sscan: TableScanDesc) {
    let scan: HeapScanDesc = sscan as HeapScanDesc;

    /* Note: no locking manipulations needed */

    /*
     * unpin scan buffers
     */
    if BufferIsValid((*scan).rs_cbuf) {
        ReleaseBuffer((*scan).rs_cbuf);
    }

    if BufferIsValid((*scan).rs_vmbuffer) {
        ReleaseBuffer((*scan).rs_vmbuffer);
    }

    /*
     * Must free the read stream before freeing the BufferAccessStrategy.
     */
    if !(*scan).rs_read_stream.is_null() {
        read_stream_end((*scan).rs_read_stream);
    }

    /*
     * decrement relation reference count and free scan descriptor storage
     */
    RelationDecrementReferenceCount((*scan).rs_base.rs_rd);

    if !(*scan).rs_base.rs_key.is_null() {
        pfree((*scan).rs_base.rs_key as *mut c_void);
    }

    if !(*scan).rs_strategy.is_null() {
        FreeAccessStrategy((*scan).rs_strategy);
    }

    if !(*scan).rs_parallelworkerdata.is_null() {
        pfree((*scan).rs_parallelworkerdata as *mut c_void);
    }

    if ((*scan).rs_base.rs_flags & SO_TEMP_SNAPSHOT as uint32) != 0 {
        UnregisterSnapshot((*scan).rs_base.rs_snapshot);
    }

    if !(*scan).rs_base.rs_instrument.is_null() {
        pfree((*scan).rs_base.rs_instrument as *mut c_void);
    }

    pfree(scan as *mut c_void);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_getnext(sscan: TableScanDesc, direction: ScanDirection) -> HeapTuple {
    pg_func!(heap_getnext);
    let scan: HeapScanDesc = sscan as HeapScanDesc;

    /*
     * This is still widely used directly, without going through table AM, so
     * add a safety check.  It's possible we should, at a later point,
     * downgrade this to an assert. The reason for checking the AM routine,
     * rather than the AM oid, is that this allows to write regression tests
     * that create another AM reusing the heap handler.
     */
    if unlikely((*(*sscan).rs_rd).rd_tableam != GetHeapamTableAmRoutine()) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg_internal!("only heap AM is supported")
        );
    }

    /* Note: no locking manipulations needed */

    if ((*scan).rs_base.rs_flags & SO_ALLOW_PAGEMODE as uint32) != 0 {
        heapgettup_pagemode(
            scan,
            direction,
            (*scan).rs_base.rs_nkeys,
            (*scan).rs_base.rs_key,
        );
    } else {
        heapgettup(
            scan,
            direction,
            (*scan).rs_base.rs_nkeys,
            (*scan).rs_base.rs_key,
        );
    }

    if (*scan).rs_ctup.t_data.is_null() {
        return null_mut();
    }

    /*
     * if we get here it means we have a new current scan tuple, so point to
     * the proper return buffer and return the tuple.
     */

    pgstat_count_heap_getnext((*scan).rs_base.rs_rd);

    &raw mut (*scan).rs_ctup
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_getnextslot(
    sscan: TableScanDesc,
    direction: ScanDirection,
    slot: *mut TupleTableSlot,
) -> bool {
    let scan: HeapScanDesc = sscan as HeapScanDesc;

    /* Note: no locking manipulations needed */

    /*
     * PERF: the next visible tuple of the current page, with nothing else
     * to do than below: that path sets a non-NULL t_data, so the test for
     * the end of the scan would pass.  The rest, 19.0's code, is out of line
     * in heap_getnextslot_other(), so that this path saves only the
     * registers its one call needs.
     */
    if ((*sscan).rs_flags & SO_ALLOW_PAGEMODE as uint32) != 0
        && heapgettup_pagemode_next_on_page(scan, direction, (*sscan).rs_key)
    {
        Assert!(!(*scan).rs_ctup.t_data.is_null());

        pgstat_count_heap_getnext((*scan).rs_base.rs_rd);

        ExecStoreBufferHeapTuple(&raw mut (*scan).rs_ctup, slot, (*scan).rs_cbuf);
        return true;
    }
    heap_getnextslot_other(sscan, direction, slot)
}

/* PERF: the cases of heap_getnextslot other than its first; see there */
#[inline(never)]
unsafe extern "C" fn heap_getnextslot_other(
    sscan: TableScanDesc,
    direction: ScanDirection,
    slot: *mut TupleTableSlot,
) -> bool {
    let scan: HeapScanDesc = sscan as HeapScanDesc;

    if ((*sscan).rs_flags & SO_ALLOW_PAGEMODE as uint32) != 0 {
        heapgettup_pagemode(scan, direction, (*sscan).rs_nkeys, (*sscan).rs_key);
    } else {
        heapgettup(scan, direction, (*sscan).rs_nkeys, (*sscan).rs_key);
    }

    if (*scan).rs_ctup.t_data.is_null() {
        ExecClearTuple(slot);
        return false;
    }

    /*
     * if we get here it means we have a new current scan tuple, so point to
     * the proper return buffer and return the tuple.
     */

    pgstat_count_heap_getnext((*scan).rs_base.rs_rd);

    ExecStoreBufferHeapTuple(&raw mut (*scan).rs_ctup, slot, (*scan).rs_cbuf);
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_set_tidrange(
    sscan: TableScanDesc,
    mintid: ItemPointer,
    maxtid: ItemPointer,
) {
    let scan: HeapScanDesc = sscan as HeapScanDesc;
    let startBlk: BlockNumber;
    let numBlks: BlockNumber;
    /* uninitialized in the C; set by ItemPointerSet below */
    let mut highestItem: ItemPointerData = zeroed();
    /* uninitialized in the C; set by ItemPointerSet below */
    let mut lowestItem: ItemPointerData = zeroed();

    /*
     * For relations without any pages, we can simply leave the TID range
     * unset.  There will be no tuples to scan, therefore no tuples outside
     * the given TID range.
     */
    if (*scan).rs_nblocks == 0 {
        return;
    }

    /*
     * Set up some ItemPointers which point to the first and last possible
     * tuples in the heap.
     */
    ItemPointerSet(
        &raw mut highestItem,
        (*scan).rs_nblocks - 1,
        MaxOffsetNumber,
    );
    ItemPointerSet(&raw mut lowestItem, 0, FirstOffsetNumber);

    /*
     * If the given maximum TID is below the highest possible TID in the
     * relation, then restrict the range to that, otherwise we scan to the end
     * of the relation.
     */
    if ItemPointerCompare(maxtid, &raw const highestItem) < 0 {
        ItemPointerCopy(maxtid, &raw mut highestItem);
    }

    /*
     * If the given minimum TID is above the lowest possible TID in the
     * relation, then restrict the range to only scan for TIDs above that.
     */
    if ItemPointerCompare(mintid, &raw const lowestItem) > 0 {
        ItemPointerCopy(mintid, &raw mut lowestItem);
    }

    /*
     * Check for an empty range and protect from would be negative results
     * from the numBlks calculation below.
     */
    if ItemPointerCompare(&raw const highestItem, &raw const lowestItem) < 0 {
        /* Set an empty range of blocks to scan */
        heap_setscanlimits(sscan, 0, 0);
        return;
    }

    /*
     * Calculate the first block and the number of blocks we must scan. We
     * could be more aggressive here and perform some more validation to try
     * and further narrow the scope of blocks to scan by checking if the
     * lowestItem has an offset above MaxOffsetNumber.  In this case, we could
     * advance startBlk by one.  Likewise, if highestItem has an offset of 0
     * we could scan one fewer blocks.  However, such an optimization does not
     * seem worth troubling over, currently.
     */
    startBlk = ItemPointerGetBlockNumberNoCheck(&raw const lowestItem);

    /* uint32 arithmetic, wrapping as in the C */
    numBlks = ItemPointerGetBlockNumberNoCheck(&raw const highestItem)
        .wrapping_sub(ItemPointerGetBlockNumberNoCheck(&raw const lowestItem))
        .wrapping_add(1);

    /* Set the start block and number of blocks to scan */
    heap_setscanlimits(sscan, startBlk, numBlks);

    /* Finally, set the TID range in sscan */
    ItemPointerCopy(
        &raw const lowestItem,
        &raw mut (*sscan).st.tidrange.rs_mintid,
    );
    ItemPointerCopy(
        &raw const highestItem,
        &raw mut (*sscan).st.tidrange.rs_maxtid,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_getnextslot_tidrange(
    sscan: TableScanDesc,
    direction: ScanDirection,
    slot: *mut TupleTableSlot,
) -> bool {
    let scan: HeapScanDesc = sscan as HeapScanDesc;
    let mintid: ItemPointer = &raw mut (*sscan).st.tidrange.rs_mintid;
    let maxtid: ItemPointer = &raw mut (*sscan).st.tidrange.rs_maxtid;

    /* Note: no locking manipulations needed */
    loop {
        if ((*sscan).rs_flags & SO_ALLOW_PAGEMODE as uint32) != 0 {
            heapgettup_pagemode(scan, direction, (*sscan).rs_nkeys, (*sscan).rs_key);
        } else {
            heapgettup(scan, direction, (*sscan).rs_nkeys, (*sscan).rs_key);
        }

        if (*scan).rs_ctup.t_data.is_null() {
            ExecClearTuple(slot);
            return false;
        }

        /*
         * heap_set_tidrange will have used heap_setscanlimits to limit the
         * range of pages we scan to only ones that can contain the TID range
         * we're scanning for.  Here we must filter out any tuples from these
         * pages that are outside of that range.
         */
        if ItemPointerCompare(&raw const (*scan).rs_ctup.t_self, mintid) < 0 {
            ExecClearTuple(slot);

            /*
             * When scanning backwards, the TIDs will be in descending order.
             * Future tuples in this direction will be lower still, so we can
             * just return false to indicate there will be no more tuples.
             */
            if ScanDirectionIsBackward(direction) {
                return false;
            }

            continue;
        }

        /*
         * Likewise for the final page, we must filter out TIDs greater than
         * maxtid.
         */
        if ItemPointerCompare(&raw const (*scan).rs_ctup.t_self, maxtid) > 0 {
            ExecClearTuple(slot);

            /*
             * When scanning forward, the TIDs will be in ascending order.
             * Future tuples in this direction will be higher still, so we can
             * just return false to indicate there will be no more tuples.
             */
            if ScanDirectionIsForward(direction) {
                return false;
            }
            continue;
        }

        break;
    }

    /*
     * if we get here it means we have a new current scan tuple, so point to
     * the proper return buffer and return the tuple.
     */
    pgstat_count_heap_getnext((*scan).rs_base.rs_rd);

    ExecStoreBufferHeapTuple(&raw mut (*scan).rs_ctup, slot, (*scan).rs_cbuf);
    true
}

/*
 *	heap_fetch		- retrieve tuple with given tid
 *
 * On entry, tuple->t_self is the TID to fetch.  We pin the buffer holding
 * the tuple, fill in the remaining fields of *tuple, and check the tuple
 * against the specified snapshot.
 *
 * If successful (tuple found and passes snapshot time qual), then *userbuf
 * is set to the buffer holding the tuple and true is returned.  The caller
 * must unpin the buffer when done with the tuple.
 *
 * If the tuple is not found (ie, item number references a deleted slot),
 * then tuple->t_data is set to NULL, *userbuf is set to InvalidBuffer,
 * and false is returned.
 *
 * If the tuple is found but fails the time qual check, then the behavior
 * depends on the keep_buf parameter.  If keep_buf is false, the results
 * are the same as for the tuple-not-found case.  If keep_buf is true,
 * then tuple->t_data and *userbuf are returned as for the success case,
 * and again the caller must unpin the buffer; but false is returned.
 *
 * heap_fetch does not follow HOT chains: only the exact TID requested will
 * be fetched.
 *
 * It is somewhat inconsistent that we ereport() on invalid block number but
 * return false on invalid item number.  There are a couple of reasons though.
 * One is that the caller can relatively easily check the block number for
 * validity, but cannot check the item number without reading the page
 * himself.  Another is that when we are following a t_ctid link, we can be
 * reasonably confident that the page number is valid (since VACUUM shouldn't
 * truncate off the destination page without having killed the referencing
 * tuple first), but the item number might well not be good.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_fetch(
    relation: Relation,
    snapshot: Snapshot,
    tuple: HeapTuple,
    userbuf: *mut Buffer,
    keep_buf: bool,
) -> bool {
    let tid: ItemPointer = &raw mut (*tuple).t_self;
    let lp: ItemId;
    let buffer: Buffer;
    let page: Page;
    let offnum: OffsetNumber;
    let valid: bool;

    /*
     * Fetch and pin the appropriate page of the relation.
     */
    buffer = ReadBuffer(relation, ItemPointerGetBlockNumber(tid));

    /*
     * Need share lock on buffer to examine tuple commit status.
     */
    LockBuffer(buffer, BUFFER_LOCK_SHARE);
    page = BufferGetPage(buffer);

    /*
     * We'd better check for out-of-range offnum in case of VACUUM since the
     * TID was obtained.
     */
    offnum = ItemPointerGetOffsetNumber(tid);
    if offnum < FirstOffsetNumber || offnum > PageGetMaxOffsetNumber(page) {
        UnlockReleaseBuffer(buffer);
        *userbuf = InvalidBuffer;
        (*tuple).t_data = null_mut();
        return false;
    }

    /*
     * get the item line pointer corresponding to the requested tid
     */
    lp = PageGetItemId(page, offnum);

    /*
     * Must check for deleted tuple.
     */
    if !ItemIdIsNormal(lp) {
        UnlockReleaseBuffer(buffer);
        *userbuf = InvalidBuffer;
        (*tuple).t_data = null_mut();
        return false;
    }

    /*
     * fill in *tuple fields
     */
    (*tuple).t_data = PageGetItem(page, lp) as HeapTupleHeader;
    (*tuple).t_len = ItemIdGetLength(lp) as uint32;
    (*tuple).t_tableOid = RelationGetRelid(relation);

    /*
     * check tuple visibility, then release lock
     */
    valid = HeapTupleSatisfiesVisibility(tuple, snapshot, buffer);

    if valid {
        PredicateLockTID(
            relation,
            &raw const (*tuple).t_self,
            snapshot,
            HeapTupleHeaderGetXmin((*tuple).t_data),
        );
    }

    HeapCheckForSerializableConflictOut(valid, relation, tuple, buffer, snapshot);

    LockBuffer(buffer, BUFFER_LOCK_UNLOCK);

    if valid {
        /*
         * All checks passed, so return the tuple as valid. Caller is now
         * responsible for releasing the buffer.
         */
        *userbuf = buffer;

        return true;
    }

    /* Tuple failed time qual, but maybe caller wants to see it anyway. */
    if keep_buf {
        *userbuf = buffer;
    } else {
        ReleaseBuffer(buffer);
        *userbuf = InvalidBuffer;
        (*tuple).t_data = null_mut();
    }

    false
}

/*
 *	heap_get_latest_tid -  get the latest tid of a specified tuple
 *
 * Actually, this gets the latest version that is visible according to the
 * scan's snapshot.  Create a scan using SnapshotDirty to get the very latest,
 * possibly uncommitted version.
 *
 * *tid is both an input and an output parameter: it is updated to
 * show the latest version of the row.  Note that it will not be changed
 * if no version of the row passes the snapshot test.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_get_latest_tid(sscan: TableScanDesc, tid: ItemPointer) {
    let relation: Relation = (*sscan).rs_rd;
    let snapshot: Snapshot = (*sscan).rs_snapshot;
    let mut ctid: ItemPointerData;
    let mut priorXmax: TransactionId;

    /*
     * table_tuple_get_latest_tid() verified that the passed in tid is valid.
     * Assume that t_ctid links are valid however - there shouldn't be invalid
     * ones in the table.
     */
    Assert!(ItemPointerIsValid(tid));

    /*
     * Loop to chase down t_ctid links.  At top of loop, ctid is the tuple we
     * need to examine, and *tid is the TID we will return if ctid turns out
     * to be bogus.
     *
     * Note that we will loop until we reach the end of the t_ctid chain.
     * Depending on the snapshot passed, there might be at most one visible
     * version of the row, but we don't try to optimize for that.
     */
    ctid = *tid;
    priorXmax = InvalidTransactionId; /* cannot check first XMIN */
    loop {
        let buffer: Buffer;
        let page: Page;
        let offnum: OffsetNumber;
        let lp: ItemId;
        /* uninitialized in the C; every field is assigned below */
        let mut tp: HeapTupleData = zeroed();
        let valid: bool;

        /*
         * Read, pin, and lock the page.
         */
        buffer = ReadBuffer(relation, ItemPointerGetBlockNumber(&raw const ctid));
        LockBuffer(buffer, BUFFER_LOCK_SHARE);
        page = BufferGetPage(buffer);

        /*
         * Check for bogus item number.  This is not treated as an error
         * condition because it can happen while following a t_ctid link. We
         * just assume that the prior tid is OK and return it unchanged.
         */
        offnum = ItemPointerGetOffsetNumber(&raw const ctid);
        if offnum < FirstOffsetNumber || offnum > PageGetMaxOffsetNumber(page) {
            UnlockReleaseBuffer(buffer);
            break;
        }
        lp = PageGetItemId(page, offnum);
        if !ItemIdIsNormal(lp) {
            UnlockReleaseBuffer(buffer);
            break;
        }

        /* OK to access the tuple */
        tp.t_self = ctid;
        tp.t_data = PageGetItem(page, lp) as HeapTupleHeader;
        tp.t_len = ItemIdGetLength(lp) as uint32;
        tp.t_tableOid = RelationGetRelid(relation);

        /*
         * After following a t_ctid link, we might arrive at an unrelated
         * tuple.  Check for XMIN match.
         */
        if TransactionIdIsValid(priorXmax)
            && !TransactionIdEquals(priorXmax, HeapTupleHeaderGetXmin(tp.t_data))
        {
            UnlockReleaseBuffer(buffer);
            break;
        }

        /*
         * Check tuple visibility; if visible, set it as the new result
         * candidate.
         */
        valid = HeapTupleSatisfiesVisibility(&raw mut tp, snapshot, buffer);
        HeapCheckForSerializableConflictOut(valid, relation, &raw mut tp, buffer, snapshot);
        if valid {
            *tid = ctid;
        }

        /*
         * If there's a valid t_ctid link, follow it, else we're done.
         */
        if ((*tp.t_data).t_infomask as c_int & HEAP_XMAX_INVALID) != 0
            || HeapTupleHeaderIsOnlyLocked(tp.t_data)
            || HeapTupleHeaderIndicatesMovedPartitions(tp.t_data)
            || ItemPointerEquals(&raw const tp.t_self, &raw const (*tp.t_data).t_ctid)
        {
            UnlockReleaseBuffer(buffer);
            break;
        }

        ctid = (*tp.t_data).t_ctid;
        priorXmax = HeapTupleHeaderGetUpdateXid(tp.t_data);
        UnlockReleaseBuffer(buffer);
    } /* end of loop */
}

/*
 * UpdateXmaxHintBits - update tuple hint bits after xmax transaction ends
 *
 * This is called after we have waited for the XMAX transaction to terminate.
 * If the transaction aborted, we guarantee the XMAX_INVALID hint bit will
 * be set on exit.  If the transaction committed, we set the XMAX_COMMITTED
 * hint bit if possible --- but beware that that may not yet be possible,
 * if the transaction committed asynchronously.
 *
 * Note that if the transaction was a locker only, we set HEAP_XMAX_INVALID
 * even if it commits.
 *
 * Hence callers should look only at XMAX_INVALID.
 *
 * Note this is not allowed for tuples whose xmax is a multixact.
 */
unsafe fn UpdateXmaxHintBits(tuple: HeapTupleHeader, buffer: Buffer, xid: TransactionId) {
    Assert!(TransactionIdEquals(HeapTupleHeaderGetRawXmax(tuple), xid));
    Assert!(((*tuple).t_infomask as c_int & HEAP_XMAX_IS_MULTI) == 0);

    if ((*tuple).t_infomask as c_int & (HEAP_XMAX_COMMITTED | HEAP_XMAX_INVALID)) == 0 {
        if !HEAP_XMAX_IS_LOCKED_ONLY((*tuple).t_infomask) && TransactionIdDidCommit(xid) {
            HeapTupleSetHintBits(tuple, buffer, HEAP_XMAX_COMMITTED as uint16, xid);
        } else {
            HeapTupleSetHintBits(
                tuple,
                buffer,
                HEAP_XMAX_INVALID as uint16,
                InvalidTransactionId,
            );
        }
    }
}

/*
 * GetBulkInsertState - prepare status object for a bulk insert
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetBulkInsertState() -> BulkInsertState {
    let bistate: BulkInsertState;

    bistate = palloc_object::<BulkInsertStateData>();
    (*bistate).strategy = GetAccessStrategy(BAS_BULKWRITE);
    (*bistate).current_buf = InvalidBuffer;
    (*bistate).next_free = InvalidBlockNumber;
    (*bistate).last_free = InvalidBlockNumber;
    (*bistate).already_extended_by = 0;
    bistate
}

/*
 * FreeBulkInsertState - clean up after finishing a bulk insert
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FreeBulkInsertState(bistate: BulkInsertState) {
    if (*bistate).current_buf != InvalidBuffer {
        ReleaseBuffer((*bistate).current_buf);
    }
    FreeAccessStrategy((*bistate).strategy);
    pfree(bistate as *mut c_void);
}

/*
 * ReleaseBulkInsertStatePin - release a buffer currently held in bistate
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReleaseBulkInsertStatePin(bistate: BulkInsertState) {
    if (*bistate).current_buf != InvalidBuffer {
        ReleaseBuffer((*bistate).current_buf);
    }
    (*bistate).current_buf = InvalidBuffer;

    /*
     * Despite the name, we also reset bulk relation extension state.
     * Otherwise we can end up erroring out due to looking for free space in
     * ->next_free of one partition, even though ->next_free was set when
     * extending another partition. It could obviously also be bad for
     * efficiency to look at existing blocks at offsets from another
     * partition, even if we don't error out.
     */
    (*bistate).next_free = InvalidBlockNumber;
    (*bistate).last_free = InvalidBlockNumber;
}

/*
 *	heap_insert		- insert tuple into a heap
 *
 * The new tuple is stamped with current transaction ID and the specified
 * command ID.
 *
 * See table_tuple_insert for comments about most of the input flags, except
 * that this routine directly takes a tuple rather than a slot.
 *
 * There's corresponding HEAP_INSERT_ options to all the TABLE_INSERT_
 * options, and there additionally is HEAP_INSERT_SPECULATIVE which is used to
 * implement table_tuple_insert_speculative().
 *
 * On return the header fields of *tup are updated to match the stored tuple;
 * in particular tup->t_self receives the actual TID where the tuple was
 * stored.  But note that any toasting of fields within the tuple data is NOT
 * reflected into *tup.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_insert(
    relation: Relation,
    tup: HeapTuple,
    cid: CommandId,
    options: uint32,
    bistate: BulkInsertState,
) {
    let xid: TransactionId = GetCurrentTransactionId();
    let heaptup: HeapTuple;
    let buffer: Buffer;
    let page: Page;
    let mut vmbuffer: Buffer = InvalidBuffer;
    let mut clear_all_visible: bool = false;
    let mut vmbuffer_modified: bool = false;

    /* Cheap, simplistic check that the tuple matches the rel's rowtype. */
    Assert!(
        HeapTupleHeaderGetNatts((*tup).t_data) <= RelationGetNumberOfAttributes(relation) as c_int
    );

    AssertHasSnapshotForToast(relation);

    /*
     * Fill in tuple header fields and toast the tuple if necessary.
     *
     * Note: below this point, heaptup is the data we actually intend to store
     * into the relation; tup is the caller's original untoasted data.
     */
    heaptup = heap_prepare_insert(relation, tup, xid, cid, options);

    /*
     * Find buffer to insert this tuple into.  If the page is all visible,
     * this will also pin the requisite visibility map page.
     */
    buffer = RelationGetBufferForTuple(
        relation,
        (*heaptup).t_len as Size,
        InvalidBuffer,
        options,
        bistate,
        &raw mut vmbuffer,
        null_mut(),
        0,
    );

    page = BufferGetPage(buffer);

    /*
     * We're about to do the actual insert -- but check for conflict first, to
     * avoid possibly having to roll back work we've just done.
     *
     * This is safe without a recheck as long as there is no possibility of
     * another process scanning the page between this check and the insert
     * being visible to the scan (i.e., an exclusive buffer content lock is
     * continuously held from this point until the tuple insert is visible).
     *
     * For a heap insert, we only need to check for table-level SSI locks. Our
     * new tuple can't possibly conflict with existing tuple locks, and heap
     * page locks are only consolidated versions of tuple locks; they do not
     * lock "gaps" as index page locks do.  So we don't need to specify a
     * buffer when making the call, which makes for a faster check.
     */
    CheckForSerializableConflictIn(relation, null_mut(), InvalidBlockNumber);

    /* Lock the vmbuffer before the critical section */
    if PageIsAllVisible(page) {
        LockBuffer(vmbuffer, BUFFER_LOCK_EXCLUSIVE);
        clear_all_visible = true;
    }

    /* NO EREPORT(ERROR) from here till changes are logged */
    START_CRIT_SECTION();

    RelationPutHeapTuple(
        relation,
        buffer,
        heaptup,
        (options & HEAP_INSERT_SPECULATIVE as uint32) != 0,
    );

    if clear_all_visible {
        /* It's possible the VM bits were already clear */
        if visibilitymap_clear(
            relation,
            ItemPointerGetBlockNumber(&raw const (*heaptup).t_self),
            vmbuffer,
            VISIBILITYMAP_VALID_BITS as uint8,
        ) {
            vmbuffer_modified = true;
        }

        PageClearAllVisible(page);
    }

    /*
     * Set pd_prune_xid to trigger heap_page_prune_and_freeze() once the page
     * is full so that we can set the page all-visible in the VM on the next
     * page access.
     *
     * Setting pd_prune_xid is also handy if the inserting transaction
     * eventually aborts making this tuple DEAD and hence available for
     * pruning. If no other tuple in this page is UPDATEd/DELETEd, the aborted
     * tuple would never otherwise be pruned until next vacuum is triggered.
     *
     * Don't set it if we are in bootstrap mode or we are inserting a frozen
     * tuple, as there is no further pruning/freezing needed in those cases.
     */
    if TransactionIdIsNormal(xid) && (options & HEAP_INSERT_FROZEN as uint32) == 0 {
        PageSetPrunable(page, xid);
    }

    MarkBufferDirty(buffer);

    /* XLOG stuff */
    if RelationNeedsWAL(relation) {
        /*
         * uninitialized in the C; its 3 registered bytes (SizeOfHeapInsert)
         * are all assigned below, the padding byte after them is not
         * registered
         */
        let mut xlrec: xl_heap_insert = zeroed();
        /*
         * uninitialized in the C; its 5 registered bytes (SizeOfHeapHeader)
         * are all assigned below, the padding byte after them is not
         * registered
         */
        let mut xlhdr: xl_heap_header = zeroed();
        let recptr: XLogRecPtr;
        let mut info: uint8 = XLOG_HEAP_INSERT as uint8;
        let mut bufflags: c_int = 0;

        /*
         * If this is a catalog, we need to transmit combo CIDs to properly
         * decode, so log that as well.
         */
        if RelationIsAccessibleInLogicalDecoding(relation) {
            log_heap_new_cid(relation, heaptup);
        }

        /*
         * If this is the single and first tuple on page, we can reinit the
         * page instead of restoring the whole thing.  Set flag, and hide
         * buffer references from XLogInsert.
         */
        if ItemPointerGetOffsetNumber(&raw const (*heaptup).t_self) == FirstOffsetNumber
            && PageGetMaxOffsetNumber(page) == FirstOffsetNumber
        {
            info |= XLOG_HEAP_INIT_PAGE as uint8;
            bufflags |= REGBUF_WILL_INIT;
        }

        xlrec.offnum = ItemPointerGetOffsetNumber(&raw const (*heaptup).t_self);
        xlrec.flags = 0;
        if clear_all_visible {
            xlrec.flags |= XLH_INSERT_ALL_VISIBLE_CLEARED as uint8;
        }
        if (options & HEAP_INSERT_SPECULATIVE as uint32) != 0 {
            xlrec.flags |= XLH_INSERT_IS_SPECULATIVE as uint8;
        }
        Assert!(
            ItemPointerGetBlockNumber(&raw const (*heaptup).t_self) == BufferGetBlockNumber(buffer)
        );

        /*
         * For logical decoding, we need the tuple even if we're doing a full
         * page write, so make sure it's included even if we take a full-page
         * image. (XXX We could alternatively store a pointer into the FPW).
         */
        if RelationIsLogicallyLogged(relation) && (options & HEAP_INSERT_NO_LOGICAL as uint32) == 0
        {
            xlrec.flags |= XLH_INSERT_CONTAINS_NEW_TUPLE as uint8;
            bufflags |= REGBUF_KEEP_DATA;

            if IsToastRelation(relation) {
                xlrec.flags |= XLH_INSERT_ON_TOAST_RELATION as uint8;
            }
        }

        XLogBeginInsert();
        XLogRegisterData(
            &raw const xlrec as *const c_void,
            SizeOfHeapInsert as uint32,
        );

        xlhdr.t_infomask2 = (*(*heaptup).t_data).t_infomask2;
        xlhdr.t_infomask = (*(*heaptup).t_data).t_infomask;
        xlhdr.t_hoff = (*(*heaptup).t_data).t_hoff;

        /*
         * note we mark xlhdr as belonging to buffer; if XLogInsert decides to
         * write the whole page to the xlog, we don't need to store
         * xl_heap_header in the xlog.
         */
        XLogRegisterBuffer(
            HEAP_INSERT_BLKREF_HEAP as uint8,
            buffer,
            (REGBUF_STANDARD | bufflags) as uint8,
        );
        XLogRegisterBufData(
            HEAP_INSERT_BLKREF_HEAP as uint8,
            &raw const xlhdr as *const c_void,
            SizeOfHeapHeader as uint32,
        );
        /* PG73FORMAT: write bitmap [+ padding] [+ oid] + data */
        /* uint32 - size_t is computed in size_t, then passed as uint32 */
        XLogRegisterBufData(
            HEAP_INSERT_BLKREF_HEAP as uint8,
            ((*heaptup).t_data as *mut c_char).wrapping_add(SizeofHeapTupleHeader) as *const c_void,
            ((*heaptup).t_len as usize).wrapping_sub(SizeofHeapTupleHeader) as uint32,
        );

        /* filtering by origin on a row level is much more efficient */
        XLogSetRecordFlags(XLOG_INCLUDE_ORIGIN as uint8);

        if vmbuffer_modified {
            XLogRegisterBuffer(HEAP_INSERT_BLKREF_VM as uint8, vmbuffer, 0);
        }

        recptr = XLogInsert(RM_HEAP_ID as RmgrId, info);

        PageSetLSN(page, recptr);

        if vmbuffer_modified {
            PageSetLSN(BufferGetPage(vmbuffer), recptr);
        }
    }

    END_CRIT_SECTION();

    UnlockReleaseBuffer(buffer);

    /*
     * We locked vmbuffer if clear_all_visible was true regardless of whether
     * or not we ended up modifying the vmbuffer.
     */
    if clear_all_visible {
        LockBuffer(vmbuffer, BUFFER_LOCK_UNLOCK);
    }
    if BufferIsValid(vmbuffer) {
        ReleaseBuffer(vmbuffer);
    }

    /*
     * If tuple is cacheable, mark it for invalidation from the caches in case
     * we abort.  Note it is OK to do this after releasing the buffer, because
     * the heaptup data structure is all in local memory, not in the shared
     * buffer.
     */
    CacheInvalidateHeapTuple(relation, heaptup, null_mut());

    /* Note: speculative insertions are counted too, even if aborted later */
    pgstat_count_heap_insert(relation, 1);

    /*
     * If heaptup is a private copy, release it.  Don't forget to copy t_self
     * back to the caller's image, too.
     */
    if heaptup != tup {
        (*tup).t_self = (*heaptup).t_self;
        heap_freetuple(heaptup);
    }
}

/*
 * Subroutine for heap_insert(). Prepares a tuple for insertion. This sets the
 * tuple header fields and toasts the tuple if necessary.  Returns a toasted
 * version of the tuple if it was toasted, or the original tuple if not. Note
 * that in any case, the header fields are also set in the original tuple.
 */
unsafe fn heap_prepare_insert(
    relation: Relation,
    tup: HeapTuple,
    xid: TransactionId,
    cid: CommandId,
    options: uint32,
) -> HeapTuple {
    pg_func!(heap_prepare_insert);

    /*
     * To allow parallel inserts, we need to ensure that they are safe to be
     * performed in workers. We have the infrastructure to allow parallel
     * inserts in general except for the cases where inserts generate a new
     * CommandId (eg. inserts into a table having a foreign key column).
     */
    if IsParallelWorker() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TRANSACTION_STATE),
            errmsg!("cannot insert tuples in a parallel worker")
        );
    }

    /* don't need to unset HEAP_IS_DATUM, it's part of HEAP_XACT_MASK */

    /* uint16 &= int, |= int: computed in int and truncated, as in the C */
    (*(*tup).t_data).t_infomask =
        ((*(*tup).t_data).t_infomask as c_int & !HEAP_XACT_MASK) as uint16;
    (*(*tup).t_data).t_infomask2 =
        ((*(*tup).t_data).t_infomask2 as c_int & !HEAP2_XACT_MASK) as uint16;
    (*(*tup).t_data).t_infomask =
        ((*(*tup).t_data).t_infomask as c_int | HEAP_XMAX_INVALID) as uint16;
    HeapTupleHeaderSetXmin((*tup).t_data, xid);
    if (options & HEAP_INSERT_FROZEN as uint32) != 0 {
        HeapTupleHeaderSetXminFrozen((*tup).t_data);
    }

    HeapTupleHeaderSetCmin((*tup).t_data, cid);
    HeapTupleHeaderSetXmax((*tup).t_data, 0); /* for cleanliness */
    (*tup).t_tableOid = RelationGetRelid(relation);

    /*
     * If the new tuple is too big for storage or contains already toasted
     * out-of-line attributes from some other relation, invoke the toaster.
     */
    if (*(*relation).rd_rel).relkind != RELKIND_RELATION as c_char
        && (*(*relation).rd_rel).relkind != RELKIND_MATVIEW as c_char
    {
        /* toast table entries should never be recursively toasted */
        Assert!(!HeapTupleHasExternal(tup));
        tup
    } else if HeapTupleHasExternal(tup) || (*tup).t_len as Size > TOAST_TUPLE_THRESHOLD {
        heap_toast_insert_or_update(relation, tup, null_mut(), options)
    } else {
        tup
    }
}

/*
 * Helper for heap_multi_insert() that computes the number of entire pages
 * that inserting the remaining heaptuples requires. Used to determine how
 * much the relation needs to be extended by.
 */
unsafe fn heap_multi_insert_pages(
    heaptuples: *mut HeapTuple,
    done: c_int,
    ntuples: c_int,
    saveFreeSpace: Size,
) -> c_int {
    /* size_t arithmetic, wrapping as in the C */
    let mut page_avail: usize = (BLCKSZ as usize)
        .wrapping_sub(SizeOfPageHeaderData)
        .wrapping_sub(saveFreeSpace);
    let mut npages: c_int = 1;

    let mut i: c_int = done;
    while i < ntuples {
        let tup_sz: usize = size_of::<ItemIdData>()
            .wrapping_add(MAXALIGN((*(*heaptuples.add(i as usize))).t_len as usize));

        if page_avail < tup_sz {
            npages += 1;
            page_avail = (BLCKSZ as usize)
                .wrapping_sub(SizeOfPageHeaderData)
                .wrapping_sub(saveFreeSpace);
        }
        /* wraps when one tuple is larger than a page's free space, as in the C */
        page_avail = page_avail.wrapping_sub(tup_sz);
        i += 1;
    }

    npages
}

/*
 *	heap_multi_insert	- insert multiple tuples into a heap
 *
 * This is like heap_insert(), but inserts multiple tuples in one operation.
 * That's faster than calling heap_insert() in a loop, because when multiple
 * tuples can be inserted on a single page, we can write just a single WAL
 * record covering all of them, and only need to lock/unlock the page once.
 *
 * Note: this leaks memory into the current memory context. You can create a
 * temporary context before calling this, if that's a problem.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_multi_insert(
    relation: Relation,
    slots: *mut *mut TupleTableSlot,
    ntuples: c_int,
    cid: CommandId,
    options: uint32,
    bistate: BulkInsertState,
) {
    let xid: TransactionId = GetCurrentTransactionId();
    let heaptuples: *mut HeapTuple;
    let mut i: c_int;
    let mut ndone: c_int;
    /*
     * uninitialized in the C; zeroed so its padding is deterministic: the
     * byte after xl_heap_multi_insert.flags and the SHORTALIGN bytes before
     * each xl_multi_insert_tuple are registered but never assigned
     */
    let mut scratch: PGAlignedBlock = zeroed();
    let mut page: Page;
    let mut vmbuffer: Buffer = InvalidBuffer;
    let needwal: bool;
    let saveFreeSpace: Size;
    let need_tuple_data: bool = RelationIsLogicallyLogged(relation);
    let need_cids: bool = RelationIsAccessibleInLogicalDecoding(relation);
    let mut starting_with_empty_page: bool = false;
    let mut npages: c_int = 0;
    let mut npages_used: c_int = 0;

    /* currently not needed (thus unsupported) for heap_multi_insert() */
    Assert!((options & HEAP_INSERT_NO_LOGICAL as uint32) == 0);

    AssertHasSnapshotForToast(relation);

    needwal = RelationNeedsWAL(relation);
    saveFreeSpace = RelationGetTargetPageFreeSpace(relation, HEAP_DEFAULT_FILLFACTOR) as Size;

    /* Toast and set header data in all the slots */
    /* int * size_t is computed in size_t, wrapping as in the C */
    heaptuples = palloc((ntuples as usize).wrapping_mul(size_of::<HeapTuple>())) as *mut HeapTuple;
    i = 0;
    while i < ntuples {
        let tuple: HeapTuple;

        tuple = ExecFetchSlotHeapTuple(*slots.add(i as usize), true, null_mut());
        (**slots.add(i as usize)).tts_tableOid = RelationGetRelid(relation);
        (*tuple).t_tableOid = (**slots.add(i as usize)).tts_tableOid;
        *heaptuples.add(i as usize) = heap_prepare_insert(relation, tuple, xid, cid, options);
        i += 1;
    }

    /*
     * We're about to do the actual inserts -- but check for conflict first,
     * to minimize the possibility of having to roll back work we've just
     * done.
     *
     * A check here does not definitively prevent a serialization anomaly;
     * that check MUST be done at least past the point of acquiring an
     * exclusive buffer content lock on every buffer that will be affected,
     * and MAY be done after all inserts are reflected in the buffers and
     * those locks are released; otherwise there is a race condition.  Since
     * multiple buffers can be locked and unlocked in the loop below, and it
     * would not be feasible to identify and lock all of those buffers before
     * the loop, we must do a final check at the end.
     *
     * The check here could be omitted with no loss of correctness; it is
     * present strictly as an optimization.
     *
     * For heap inserts, we only need to check for table-level SSI locks. Our
     * new tuples can't possibly conflict with existing tuple locks, and heap
     * page locks are only consolidated versions of tuple locks; they do not
     * lock "gaps" as index page locks do.  So we don't need to specify a
     * buffer when making the call, which makes for a faster check.
     */
    CheckForSerializableConflictIn(relation, null_mut(), InvalidBlockNumber);

    ndone = 0;
    while ndone < ntuples {
        let buffer: Buffer;
        let mut clear_all_visible: bool = false;
        let mut all_frozen_set: bool = false;
        let mut vmbuffer_modified: bool = false;
        let mut nthispage: c_int;

        CHECK_FOR_INTERRUPTS();

        /*
         * Compute number of pages needed to fit the to-be-inserted tuples in
         * the worst case.  This will be used to determine how much to extend
         * the relation by in RelationGetBufferForTuple(), if needed.  If we
         * filled a prior page from scratch, we can just update our last
         * computation, but if we started with a partially filled page,
         * recompute from scratch, the number of potentially required pages
         * can vary due to tuples needing to fit onto the page, page headers
         * etc.
         */
        if ndone == 0 || !starting_with_empty_page {
            npages = heap_multi_insert_pages(heaptuples, ndone, ntuples, saveFreeSpace);
            npages_used = 0;
        } else {
            npages_used += 1;
        }

        /*
         * Find buffer where at least the next tuple will fit.  If the page is
         * all-visible, this will also pin the requisite visibility map page.
         *
         * Also pin visibility map page if COPY FREEZE inserts tuples into an
         * empty page. See all_frozen_set below.
         */
        /* npages - npages_used: both count pages of this call, at most ntuples */
        buffer = RelationGetBufferForTuple(
            relation,
            (**heaptuples.add(ndone as usize)).t_len as Size,
            InvalidBuffer,
            options,
            bistate,
            &raw mut vmbuffer,
            null_mut(),
            npages - npages_used,
        );
        page = BufferGetPage(buffer);

        starting_with_empty_page = PageGetMaxOffsetNumber(page) == 0;

        if starting_with_empty_page && (options & HEAP_INSERT_FROZEN as uint32) != 0 {
            all_frozen_set = true;
            /* Lock the vmbuffer before entering the critical section */
            LockBuffer(vmbuffer, BUFFER_LOCK_EXCLUSIVE);
        } else if PageIsAllVisible(page) && (options & HEAP_INSERT_FROZEN as uint32) == 0 {
            clear_all_visible = true;
            /* Lock the vmbuffer before entering the critical section */
            LockBuffer(vmbuffer, BUFFER_LOCK_EXCLUSIVE);
        }

        /* NO EREPORT(ERROR) from here till changes are logged */
        START_CRIT_SECTION();

        /*
         * RelationGetBufferForTuple has ensured that the first tuple fits.
         * Put that on the page, and then as many other tuples as fit.
         */
        RelationPutHeapTuple(relation, buffer, *heaptuples.add(ndone as usize), false);

        /*
         * For logical decoding we need combo CIDs to properly decode the
         * catalog.
         */
        if needwal && need_cids {
            log_heap_new_cid(relation, *heaptuples.add(ndone as usize));
        }

        nthispage = 1;
        while ndone + nthispage < ntuples {
            let heaptup: HeapTuple = *heaptuples.add((ndone + nthispage) as usize);

            /* Size arithmetic, wrapping as in the C */
            if PageGetHeapFreeSpace(page)
                < MAXALIGN((*heaptup).t_len as usize).wrapping_add(saveFreeSpace)
            {
                break;
            }

            RelationPutHeapTuple(relation, buffer, heaptup, false);

            /*
             * For logical decoding we need combo CIDs to properly decode the
             * catalog.
             */
            if needwal && need_cids {
                log_heap_new_cid(relation, heaptup);
            }
            nthispage += 1;
        }

        /*
         * If the page is all visible, need to clear that, unless we're only
         * going to add further frozen rows to it.
         *
         * If we're only adding already frozen rows to a previously empty
         * page, mark it as all-frozen and update the visibility map. We're
         * already holding a pin on the vmbuffer.
         */
        if clear_all_visible {
            Assert!((options & HEAP_INSERT_FROZEN as uint32) == 0);
            /* It's possible the VM bits were already clear */
            if visibilitymap_clear(
                relation,
                BufferGetBlockNumber(buffer),
                vmbuffer,
                VISIBILITYMAP_VALID_BITS as uint8,
            ) {
                vmbuffer_modified = true;
            }

            PageClearAllVisible(page);
        } else if all_frozen_set {
            PageSetAllVisible(page);
            PageClearPrunable(page);
            let _ = visibilitymap_set(
                BufferGetBlockNumber(buffer),
                vmbuffer,
                (VISIBILITYMAP_ALL_VISIBLE | VISIBILITYMAP_ALL_FROZEN) as uint8,
                (*relation).rd_locator,
            );
        }

        /*
         * Set pd_prune_xid. See heap_insert() for more on why we do this when
         * inserting tuples. This only makes sense if the tuples aren't frozen
         * and we're not in bootstrap mode.
         */
        if TransactionIdIsNormal(xid) && (options & HEAP_INSERT_FROZEN as uint32) == 0 {
            PageSetPrunable(page, xid);
        }

        MarkBufferDirty(buffer);

        /* XLOG stuff */
        if needwal {
            let recptr: XLogRecPtr;
            let xlrec: *mut xl_heap_multi_insert;
            let mut info: uint8 = XLOG_HEAP2_MULTI_INSERT as uint8;
            let tupledata: *mut c_char;
            let totaldatalen: c_int;
            /* scratch.data */
            let scratch_data: *mut c_char = (&raw mut scratch.data).cast::<c_char>();
            let mut scratchptr: *mut c_char = scratch_data;
            let init: bool;
            let mut bufflags: c_int = 0;

            /*
             * If the page was previously empty, we can reinit the page
             * instead of restoring the whole thing.
             */
            init = starting_with_empty_page;

            /* allocate xl_heap_multi_insert struct from the scratch area */
            xlrec = scratchptr as *mut xl_heap_multi_insert;
            scratchptr = scratchptr.wrapping_add(SizeOfHeapMultiInsert);

            /*
             * Allocate offsets array. Unless we're reinitializing the page,
             * in that case the tuples are stored in order starting at
             * FirstOffsetNumber and we don't need to store the offsets
             * explicitly.
             */
            if !init {
                scratchptr = scratchptr
                    .wrapping_add((nthispage as usize).wrapping_mul(size_of::<OffsetNumber>()));
            }

            /* the rest of the scratch space is used for tuple data */
            tupledata = scratchptr;

            /* check that the mutually exclusive flags are not both set */
            Assert!(!(clear_all_visible && all_frozen_set));

            (*xlrec).flags = 0;
            if clear_all_visible {
                (*xlrec).flags = XLH_INSERT_ALL_VISIBLE_CLEARED as uint8;
            }

            /*
             * We don't have to worry about including a conflict xid in the
             * WAL record, as HEAP_INSERT_FROZEN intentionally violates
             * visibility rules.
             */
            if all_frozen_set {
                (*xlrec).flags = XLH_INSERT_ALL_FROZEN_SET as uint8;
            }

            (*xlrec).ntuples = nthispage as uint16;

            /*
             * Write out an xl_multi_insert_tuple and the tuple data itself
             * for each tuple.
             */
            i = 0;
            while i < nthispage {
                let heaptup: HeapTuple = *heaptuples.add((ndone + i) as usize);
                let tuphdr: *mut xl_multi_insert_tuple;
                let datalen: c_int;

                if !init {
                    /* xlrec->offsets[i] */
                    *(&raw mut (*xlrec).offsets)
                        .cast::<OffsetNumber>()
                        .wrapping_add(i as usize) =
                        ItemPointerGetOffsetNumber(&raw const (*heaptup).t_self);
                }
                /* xl_multi_insert_tuple needs two-byte alignment. */
                /* (xl_multi_insert_tuple *) SHORTALIGN(scratchptr): the same address */
                tuphdr = scratchptr
                    .wrapping_add(SHORTALIGN(scratchptr as usize).wrapping_sub(scratchptr as usize))
                    as *mut xl_multi_insert_tuple;
                scratchptr = (tuphdr as *mut c_char).wrapping_add(SizeOfMultiInsertTuple);

                (*tuphdr).t_infomask2 = (*(*heaptup).t_data).t_infomask2;
                (*tuphdr).t_infomask = (*(*heaptup).t_data).t_infomask;
                (*tuphdr).t_hoff = (*(*heaptup).t_data).t_hoff;

                /* write bitmap [+ padding] [+ oid] + data */
                /* uint32 - size_t is computed in size_t, then stored in an int */
                datalen = ((*heaptup).t_len as usize).wrapping_sub(SizeofHeapTupleHeader) as c_int;
                memcpy(
                    scratchptr as *mut c_void,
                    ((*heaptup).t_data as *mut c_char).wrapping_add(SizeofHeapTupleHeader)
                        as *const c_void,
                    datalen as usize,
                );
                (*tuphdr).datalen = datalen as uint16;
                scratchptr = scratchptr.wrapping_offset(datalen as isize);
                i += 1;
            }
            totaldatalen = scratchptr.offset_from(tupledata) as c_int;
            Assert!(scratchptr.offset_from(scratch_data) < BLCKSZ as isize);

            if need_tuple_data {
                (*xlrec).flags |= XLH_INSERT_CONTAINS_NEW_TUPLE as uint8;
            }

            /*
             * Signal that this is the last xl_heap_multi_insert record
             * emitted by this call to heap_multi_insert(). Needed for logical
             * decoding so it knows when to cleanup temporary data.
             */
            if ndone + nthispage == ntuples {
                (*xlrec).flags |= XLH_INSERT_LAST_IN_MULTI as uint8;
            }

            if init {
                info |= XLOG_HEAP_INIT_PAGE as uint8;
                bufflags |= REGBUF_WILL_INIT;
            }

            /*
             * If we're doing logical decoding, include the new tuple data
             * even if we take a full-page image of the page.
             */
            if need_tuple_data {
                bufflags |= REGBUF_KEEP_DATA;
            }

            XLogBeginInsert();
            XLogRegisterData(
                xlrec as *const c_void,
                tupledata.offset_from(scratch_data) as uint32,
            );
            XLogRegisterBuffer(
                HEAP_MULTI_INSERT_BLKREF_HEAP as uint8,
                buffer,
                (REGBUF_STANDARD | bufflags) as uint8,
            );
            if all_frozen_set || vmbuffer_modified {
                XLogRegisterBuffer(HEAP_MULTI_INSERT_BLKREF_VM as uint8, vmbuffer, 0);
            }

            XLogRegisterBufData(
                HEAP_MULTI_INSERT_BLKREF_HEAP as uint8,
                tupledata as *const c_void,
                totaldatalen as uint32,
            );

            /* filtering by origin on a row level is much more efficient */
            XLogSetRecordFlags(XLOG_INCLUDE_ORIGIN as uint8);

            recptr = XLogInsert(RM_HEAP2_ID as RmgrId, info);

            PageSetLSN(page, recptr);
            if all_frozen_set || vmbuffer_modified {
                Assert!(BufferIsDirty(vmbuffer));
                PageSetLSN(BufferGetPage(vmbuffer), recptr);
            }
        }

        END_CRIT_SECTION();

        /*
         * We locked vmbuffer if clear_all_visible was true regardless of
         * whether or not we ended up modifying the vmbuffer.
         */
        if all_frozen_set || clear_all_visible {
            LockBuffer(vmbuffer, BUFFER_LOCK_UNLOCK);
        }

        UnlockReleaseBuffer(buffer);
        ndone += nthispage;

        /*
         * NB: Only release vmbuffer after inserting all tuples - it's fairly
         * likely that we'll insert into subsequent heap pages that are likely
         * to use the same vm page.
         */
    }

    /* We're done with inserting all tuples, so release the last vmbuffer. */
    if vmbuffer != InvalidBuffer {
        ReleaseBuffer(vmbuffer);
    }

    /*
     * We're done with the actual inserts.  Check for conflicts again, to
     * ensure that all rw-conflicts in to these inserts are detected.  Without
     * this final check, a sequential scan of the heap may have locked the
     * table after the "before" check, missing one opportunity to detect the
     * conflict, and then scanned the table before the new tuples were there,
     * missing the other chance to detect the conflict.
     *
     * For heap inserts, we only need to check for table-level SSI locks. Our
     * new tuples can't possibly conflict with existing tuple locks, and heap
     * page locks are only consolidated versions of tuple locks; they do not
     * lock "gaps" as index page locks do.  So we don't need to specify a
     * buffer when making the call.
     */
    CheckForSerializableConflictIn(relation, null_mut(), InvalidBlockNumber);

    /*
     * If tuples are cacheable, mark them for invalidation from the caches in
     * case we abort.  Note it is OK to do this after releasing the buffer,
     * because the heaptuples data structure is all in local memory, not in
     * the shared buffer.
     */
    if IsCatalogRelation(relation) {
        i = 0;
        while i < ntuples {
            CacheInvalidateHeapTuple(relation, *heaptuples.add(i as usize), null_mut());
            i += 1;
        }
    }

    /* copy t_self fields back to the caller's slots */
    i = 0;
    while i < ntuples {
        (**slots.add(i as usize)).tts_tid = (**heaptuples.add(i as usize)).t_self;
        i += 1;
    }

    pgstat_count_heap_insert(relation, ntuples as PgStat_Counter);
}

/*
 *	simple_heap_insert - insert a tuple
 *
 * Currently, this routine differs from heap_insert only in supplying
 * a default command ID and not allowing access to the speedup options.
 *
 * This should be used rather than using heap_insert directly in most places
 * where we are modifying system catalogs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn simple_heap_insert(relation: Relation, tup: HeapTuple) {
    heap_insert(relation, tup, GetCurrentCommandId(true), 0, null_mut());
}

/*
 * Given infomask/infomask2, compute the bits that must be saved in the
 * "infobits" field of xl_heap_delete, xl_heap_update, xl_heap_lock,
 * xl_heap_lock_updated WAL records.
 *
 * See fix_infomask_from_infobits.
 */
unsafe fn compute_infobits(infomask: uint16, infomask2: uint16) -> uint8 {
    /* an int, converted to the uint8 result */
    ((if (infomask as c_int & HEAP_XMAX_IS_MULTI) != 0 {
        XLHL_XMAX_IS_MULTI
    } else {
        0
    }) | (if (infomask as c_int & HEAP_XMAX_LOCK_ONLY) != 0 {
        XLHL_XMAX_LOCK_ONLY
    } else {
        0
    }) | (if (infomask as c_int & HEAP_XMAX_EXCL_LOCK) != 0 {
        XLHL_XMAX_EXCL_LOCK
    } else {
        0
    }) |
    /* note we ignore HEAP_XMAX_SHR_LOCK here */
    (if (infomask as c_int & HEAP_XMAX_KEYSHR_LOCK) != 0 {
        XLHL_XMAX_KEYSHR_LOCK
    } else {
        0
    }) | (if (infomask2 as c_int & HEAP_KEYS_UPDATED) != 0 {
        XLHL_KEYS_UPDATED
    } else {
        0
    })) as uint8
}

/*
 * Given two versions of the same t_infomask for a tuple, compare them and
 * return whether the relevant status for a tuple Xmax has changed.  This is
 * used after a buffer lock has been released and reacquired: we want to ensure
 * that the tuple state continues to be the same it was when we previously
 * examined it.
 *
 * Note the Xmax field itself must be compared separately.
 */
#[inline]
#[allow(clippy::needless_bool)] /* the C's if/return shape, kept */
unsafe fn xmax_infomask_changed(new_infomask: uint16, old_infomask: uint16) -> bool {
    let interesting: uint16 = (HEAP_XMAX_IS_MULTI | HEAP_XMAX_LOCK_ONLY | HEAP_LOCK_MASK) as uint16;

    if (new_infomask & interesting) != (old_infomask & interesting) {
        return true;
    }

    false
}

/*
 *	heap_delete - delete a tuple
 *
 * See table_tuple_delete() for an explanation of the parameters, except that
 * this routine directly takes a tuple rather than a slot.
 *
 * In the failure cases, the routine fills *tmfd with the tuple's t_ctid,
 * t_xmax (resolving a possible MultiXact, if necessary), and t_cmax (the last
 * only for TM_SelfModified, since we cannot obtain cmax from a combo CID
 * generated by another transaction).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_delete(
    relation: Relation,
    tid: *const ItemPointerData,
    mut cid: CommandId,
    options: uint32,
    crosscheck: Snapshot,
    wait: bool,
    tmfd: *mut TM_FailureData,
) -> TM_Result {
    pg_func!(heap_delete);
    let mut result: TM_Result;
    let xid: TransactionId = GetCurrentTransactionId();
    let lp: ItemId;
    /* uninitialized in the C; every field is assigned below */
    let mut tp: HeapTupleData = zeroed();
    let page: Page;
    let block: BlockNumber;
    let buffer: Buffer;
    let mut vmbuffer: Buffer = InvalidBuffer;
    let mut vmbuffer_modified: bool = false;
    /* uninitialized in the C; set by compute_new_xmax_infomask */
    let mut new_xmax: TransactionId = 0;
    /* uninitialized in the C; set by compute_new_xmax_infomask */
    let mut new_infomask: uint16 = 0;
    /* uninitialized in the C; set by compute_new_xmax_infomask */
    let mut new_infomask2: uint16 = 0;
    let changingPart: bool = (options & TABLE_DELETE_CHANGING_PARTITION as uint32) != 0;
    let walLogical: bool = (options & TABLE_DELETE_NO_LOGICAL as uint32) == 0;
    let mut have_tuple_lock: bool = false;
    /* uninitialized in the C; set by HeapTupleHeaderAdjustCmax */
    let mut iscombo: bool = false;
    let mut clear_all_visible: bool = false;
    let old_key_tuple: HeapTuple; /* replica identity of the tuple */
    let mut old_key_copied: bool = false;

    Assert!(ItemPointerIsValid(tid));

    AssertHasSnapshotForToast(relation);

    /*
     * Forbid this during a parallel operation, lest it allocate a combo CID.
     * Other workers might need that combo CID for visibility checks, and we
     * have no provision for broadcasting it to them.
     */
    if IsInParallelMode() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TRANSACTION_STATE),
            errmsg!("cannot delete tuples during a parallel operation")
        );
    }

    block = ItemPointerGetBlockNumber(tid);
    buffer = ReadBuffer(relation, block);
    page = BufferGetPage(buffer);

    /*
     * Before locking the buffer, pin the visibility map page if it appears to
     * be necessary.  Since we haven't got the lock yet, someone else might be
     * in the middle of changing this, so we'll need to recheck after we have
     * the lock.
     */
    if PageIsAllVisible(page) {
        visibilitymap_pin(relation, block, &raw mut vmbuffer);
    }

    LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE);

    lp = PageGetItemId(page, ItemPointerGetOffsetNumber(tid));
    Assert!(ItemIdIsNormal(lp));

    tp.t_tableOid = RelationGetRelid(relation);
    tp.t_data = PageGetItem(page, lp) as HeapTupleHeader;
    tp.t_len = ItemIdGetLength(lp) as uint32;
    tp.t_self = *tid;

    /* l1: (each "goto l1" below is a "continue 'l1") */
    'l1: loop {
        /*
         * If we didn't pin the visibility map page and the page has become all
         * visible while we were busy locking the buffer, we'll have to unlock and
         * re-lock, to avoid holding the buffer lock across an I/O.  That's a bit
         * unfortunate, but hopefully shouldn't happen often.
         */
        if vmbuffer == InvalidBuffer && PageIsAllVisible(page) {
            LockBuffer(buffer, BUFFER_LOCK_UNLOCK);
            visibilitymap_pin(relation, block, &raw mut vmbuffer);
            LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE);
        }

        result = HeapTupleSatisfiesUpdate(&raw mut tp, cid, buffer);

        if result == TM_Invisible {
            UnlockReleaseBuffer(buffer);
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("attempted to delete invisible tuple")
            );
        } else if result == TM_BeingModified && wait {
            let xwait: TransactionId;
            let infomask: uint16;

            /* must copy state data before unlocking buffer */
            xwait = HeapTupleHeaderGetRawXmax(tp.t_data);
            infomask = (*tp.t_data).t_infomask;

            /*
             * Sleep until concurrent transaction ends -- except when there's a
             * single locker and it's our own transaction.  Note we don't care
             * which lock mode the locker has, because we need the strongest one.
             *
             * Before sleeping, we need to acquire tuple lock to establish our
             * priority for the tuple (see heap_lock_tuple).  LockTuple will
             * release us when we are next-in-line for the tuple.
             *
             * If we are forced to "start over" below, we keep the tuple lock;
             * this arranges that we stay at the head of the line while rechecking
             * tuple state.
             */
            if (infomask as c_int & HEAP_XMAX_IS_MULTI) != 0 {
                let mut current_is_member: bool = false;

                if DoesMultiXactIdConflict(
                    xwait as MultiXactId,
                    infomask,
                    LockTupleExclusive,
                    &raw mut current_is_member,
                ) {
                    LockBuffer(buffer, BUFFER_LOCK_UNLOCK);

                    /*
                     * Acquire the lock, if necessary (but skip it when we're
                     * requesting a lock and already have one; avoids deadlock).
                     */
                    if !current_is_member {
                        heap_acquire_tuplock(
                            relation,
                            &raw const tp.t_self,
                            LockTupleExclusive,
                            LockWaitBlock,
                            &raw mut have_tuple_lock,
                        );
                    }

                    /* wait for multixact */
                    MultiXactIdWait(
                        xwait as MultiXactId,
                        MultiXactStatusUpdate,
                        infomask,
                        relation,
                        &raw const tp.t_self,
                        XLTW_Delete,
                        null_mut(),
                    );
                    LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE);

                    /*
                     * If xwait had just locked the tuple then some other xact
                     * could update this tuple before we get to this point.  Check
                     * for xmax change, and start over if so.
                     *
                     * We also must start over if we didn't pin the VM page, and
                     * the page has become all visible.
                     */
                    if (vmbuffer == InvalidBuffer && PageIsAllVisible(page))
                        || xmax_infomask_changed((*tp.t_data).t_infomask, infomask)
                        || !TransactionIdEquals(HeapTupleHeaderGetRawXmax(tp.t_data), xwait)
                    {
                        continue 'l1;
                    }
                }

                /*
                 * You might think the multixact is necessarily done here, but not
                 * so: it could have surviving members, namely our own xact or
                 * other subxacts of this backend.  It is legal for us to delete
                 * the tuple in either case, however (the latter case is
                 * essentially a situation of upgrading our former shared lock to
                 * exclusive).  We don't bother changing the on-disk hint bits
                 * since we are about to overwrite the xmax altogether.
                 */
            } else if !TransactionIdIsCurrentTransactionId(xwait) {
                /*
                 * Wait for regular transaction to end; but first, acquire tuple
                 * lock.
                 */
                LockBuffer(buffer, BUFFER_LOCK_UNLOCK);
                heap_acquire_tuplock(
                    relation,
                    &raw const tp.t_self,
                    LockTupleExclusive,
                    LockWaitBlock,
                    &raw mut have_tuple_lock,
                );
                XactLockTableWait(xwait, relation, &raw const tp.t_self, XLTW_Delete);
                LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE);

                /*
                 * xwait is done, but if xwait had just locked the tuple then some
                 * other xact could update this tuple before we get to this point.
                 * Check for xmax change, and start over if so.
                 *
                 * We also must start over if we didn't pin the VM page, and the
                 * page has become all visible.
                 */
                if (vmbuffer == InvalidBuffer && PageIsAllVisible(page))
                    || xmax_infomask_changed((*tp.t_data).t_infomask, infomask)
                    || !TransactionIdEquals(HeapTupleHeaderGetRawXmax(tp.t_data), xwait)
                {
                    continue 'l1;
                }

                /* Otherwise check if it committed or aborted */
                UpdateXmaxHintBits(tp.t_data, buffer, xwait);
            }

            /*
             * We may overwrite if previous xmax aborted, or if it committed but
             * only locked the tuple without updating it.
             */
            if ((*tp.t_data).t_infomask as c_int & HEAP_XMAX_INVALID) != 0
                || HEAP_XMAX_IS_LOCKED_ONLY((*tp.t_data).t_infomask)
                || HeapTupleHeaderIsOnlyLocked(tp.t_data)
            {
                result = TM_Ok;
            } else if !ItemPointerEquals(&raw const tp.t_self, &raw const (*tp.t_data).t_ctid) {
                result = TM_Updated;
            } else {
                result = TM_Deleted;
            }
        }
        break;
    }

    /* sanity check the result HeapTupleSatisfiesUpdate() and the logic above */
    if result != TM_Ok {
        Assert!(
            result == TM_SelfModified
                || result == TM_Updated
                || result == TM_Deleted
                || result == TM_BeingModified
        );
        Assert!(((*tp.t_data).t_infomask as c_int & HEAP_XMAX_INVALID) == 0);
        Assert!(
            result != TM_Updated
                || !ItemPointerEquals(&raw const tp.t_self, &raw const (*tp.t_data).t_ctid)
        );
    }

    if crosscheck != InvalidSnapshot && result == TM_Ok {
        /* Perform additional check for transaction-snapshot mode RI updates */
        if !HeapTupleSatisfiesVisibility(&raw mut tp, crosscheck, buffer) {
            result = TM_Updated;
        }
    }

    if result != TM_Ok {
        (*tmfd).ctid = (*tp.t_data).t_ctid;
        (*tmfd).xmax = HeapTupleHeaderGetUpdateXid(tp.t_data);
        if result == TM_SelfModified {
            (*tmfd).cmax = HeapTupleHeaderGetCmax(tp.t_data);
        } else {
            (*tmfd).cmax = InvalidCommandId;
        }
        UnlockReleaseBuffer(buffer);
        if have_tuple_lock {
            UnlockTupleTuplock(relation, &raw const tp.t_self, LockTupleExclusive);
        }
        if vmbuffer != InvalidBuffer {
            ReleaseBuffer(vmbuffer);
        }
        return result;
    }

    /*
     * We're about to do the actual delete -- check for conflict first, to
     * avoid possibly having to roll back work we've just done.
     *
     * This is safe without a recheck as long as there is no possibility of
     * another process scanning the page between this check and the delete
     * being visible to the scan (i.e., an exclusive buffer content lock is
     * continuously held from this point until the tuple delete is visible).
     */
    CheckForSerializableConflictIn(relation, tid, BufferGetBlockNumber(buffer));

    /* replace cid with a combo CID if necessary */
    HeapTupleHeaderAdjustCmax(tp.t_data, &raw mut cid, &raw mut iscombo);

    /*
     * Compute replica identity tuple before entering the critical section so
     * we don't PANIC upon a memory allocation failure.
     */
    old_key_tuple = if walLogical {
        ExtractReplicaIdentity(relation, &raw mut tp, true, &raw mut old_key_copied)
    } else {
        null_mut()
    };

    /*
     * If this is the first possibly-multixact-able operation in the current
     * transaction, set my per-backend OldestMemberMXactId setting. We can be
     * certain that the transaction will never become a member of any older
     * MultiXactIds than that.  (We have to do this even if we end up just
     * using our own TransactionId below, since some other backend could
     * incorporate our XID into a MultiXact immediately afterwards.)
     */
    MultiXactIdSetOldestMember();

    compute_new_xmax_infomask(
        HeapTupleHeaderGetRawXmax(tp.t_data),
        (*tp.t_data).t_infomask,
        (*tp.t_data).t_infomask2,
        xid,
        LockTupleExclusive,
        true,
        &raw mut new_xmax,
        &raw mut new_infomask,
        &raw mut new_infomask2,
    );

    /* Lock the VM before entering the critical section */
    if PageIsAllVisible(page) {
        clear_all_visible = true;
        LockBuffer(vmbuffer, BUFFER_LOCK_EXCLUSIVE);
    }

    START_CRIT_SECTION();

    /*
     * If this transaction commits, the tuple will become DEAD sooner or
     * later.  Set flag that this page is a candidate for pruning once our xid
     * falls below the OldestXmin horizon.  If the transaction finally aborts,
     * the subsequent page pruning will be a no-op and the hint will be
     * cleared.
     */
    PageSetPrunable(page, xid);

    if clear_all_visible {
        /* It's possible the VM bits were already clear */
        if visibilitymap_clear(
            relation,
            BufferGetBlockNumber(buffer),
            vmbuffer,
            VISIBILITYMAP_VALID_BITS as uint8,
        ) {
            vmbuffer_modified = true;
        }

        PageClearAllVisible(page);
    }

    /* store transaction information of xact deleting the tuple */
    /* uint16 &= int, |= uint16: computed in int and truncated, as in the C */
    (*tp.t_data).t_infomask =
        ((*tp.t_data).t_infomask as c_int & !(HEAP_XMAX_BITS | HEAP_MOVED)) as uint16;
    (*tp.t_data).t_infomask2 = ((*tp.t_data).t_infomask2 as c_int & !HEAP_KEYS_UPDATED) as uint16;
    (*tp.t_data).t_infomask |= new_infomask;
    (*tp.t_data).t_infomask2 |= new_infomask2;
    HeapTupleHeaderClearHotUpdated(tp.t_data);
    HeapTupleHeaderSetXmax(tp.t_data, new_xmax);
    HeapTupleHeaderSetCmax(tp.t_data, cid, iscombo);
    /* Make sure there is no forward chain link in t_ctid */
    (*tp.t_data).t_ctid = tp.t_self;

    /* Signal that this is actually a move into another partition */
    if changingPart {
        HeapTupleHeaderSetMovedPartitions(tp.t_data);
    }

    MarkBufferDirty(buffer);

    /*
     * XLOG stuff
     *
     * NB: heap_abort_speculative() uses the same xlog record and replay
     * routines.
     */
    if RelationNeedsWAL(relation) {
        /* uninitialized in the C; its 8 bytes are all assigned below */
        let mut xlrec: xl_heap_delete = zeroed();
        /*
         * uninitialized in the C; its 5 registered bytes (SizeOfHeapHeader)
         * are all assigned below, the padding byte after them is not
         * registered
         */
        let mut xlhdr: xl_heap_header = zeroed();
        let recptr: XLogRecPtr;

        /*
         * For logical decode we need combo CIDs to properly decode the
         * catalog
         */
        if RelationIsAccessibleInLogicalDecoding(relation) {
            log_heap_new_cid(relation, &raw mut tp);
        }

        xlrec.flags = 0;
        if clear_all_visible {
            xlrec.flags |= XLH_DELETE_ALL_VISIBLE_CLEARED as uint8;
        }
        if changingPart {
            xlrec.flags |= XLH_DELETE_IS_PARTITION_MOVE as uint8;
        }
        xlrec.infobits_set = compute_infobits((*tp.t_data).t_infomask, (*tp.t_data).t_infomask2);
        xlrec.offnum = ItemPointerGetOffsetNumber(&raw const tp.t_self);
        xlrec.xmax = new_xmax;

        if !old_key_tuple.is_null() {
            if (*(*relation).rd_rel).relreplident == REPLICA_IDENTITY_FULL as c_char {
                xlrec.flags |= XLH_DELETE_CONTAINS_OLD_TUPLE as uint8;
            } else {
                xlrec.flags |= XLH_DELETE_CONTAINS_OLD_KEY as uint8;
            }
        }

        /*
         * Mark the change as not-for-logical-decoding if caller requested so.
         *
         * (This is used for changes that affect relations not visible to
         * other transactions, such as the transient table during concurrent
         * repack.)
         */
        if !walLogical {
            xlrec.flags |= XLH_DELETE_NO_LOGICAL as uint8;
        }

        XLogBeginInsert();
        XLogRegisterData(
            &raw const xlrec as *const c_void,
            SizeOfHeapDelete as uint32,
        );

        XLogRegisterBuffer(
            HEAP_DELETE_BLKREF_HEAP as uint8,
            buffer,
            REGBUF_STANDARD as uint8,
        );

        /*
         * Log replica identity of the deleted tuple if there is one
         */
        if !old_key_tuple.is_null() {
            xlhdr.t_infomask2 = (*(*old_key_tuple).t_data).t_infomask2;
            xlhdr.t_infomask = (*(*old_key_tuple).t_data).t_infomask;
            xlhdr.t_hoff = (*(*old_key_tuple).t_data).t_hoff;

            XLogRegisterData(
                &raw const xlhdr as *const c_void,
                SizeOfHeapHeader as uint32,
            );
            /* uint32 - size_t is computed in size_t, then passed as uint32 */
            XLogRegisterData(
                ((*old_key_tuple).t_data as *mut c_char).wrapping_add(SizeofHeapTupleHeader)
                    as *const c_void,
                ((*old_key_tuple).t_len as usize).wrapping_sub(SizeofHeapTupleHeader) as uint32,
            );
        }

        /* filtering by origin on a row level is much more efficient */
        XLogSetRecordFlags(XLOG_INCLUDE_ORIGIN as uint8);

        if vmbuffer_modified {
            XLogRegisterBuffer(HEAP_DELETE_BLKREF_VM as uint8, vmbuffer, 0);
        }

        recptr = XLogInsert(RM_HEAP_ID as RmgrId, XLOG_HEAP_DELETE as uint8);

        PageSetLSN(page, recptr);

        if vmbuffer_modified {
            PageSetLSN(BufferGetPage(vmbuffer), recptr);
        }
    }

    END_CRIT_SECTION();

    /*
     * Release VM lock first, since it covers many heap blocks. We locked
     * vmbuffer if clear_all_visible was true regardless of whether or not we
     * ended up modifying the vmbuffer.
     */
    if clear_all_visible {
        LockBuffer(vmbuffer, BUFFER_LOCK_UNLOCK);
    }

    LockBuffer(buffer, BUFFER_LOCK_UNLOCK);

    if vmbuffer != InvalidBuffer {
        ReleaseBuffer(vmbuffer);
    }

    /*
     * If the tuple has toasted out-of-line attributes, we need to delete
     * those items too.  We have to do this before releasing the buffer
     * because we need to look at the contents of the tuple, but it's OK to
     * release the content lock on the buffer first.
     */
    if (*(*relation).rd_rel).relkind != RELKIND_RELATION as c_char
        && (*(*relation).rd_rel).relkind != RELKIND_MATVIEW as c_char
    {
        /* toast table entries should never be recursively toasted */
        Assert!(!HeapTupleHasExternal(&raw const tp));
    } else if HeapTupleHasExternal(&raw const tp) {
        heap_toast_delete(relation, &raw mut tp, false);
    }

    /*
     * Mark tuple for invalidation from system caches at next command
     * boundary. We have to do this before releasing the buffer because we
     * need to look at the contents of the tuple.
     */
    CacheInvalidateHeapTuple(relation, &raw mut tp, null_mut());

    /* Now we can release the buffer */
    ReleaseBuffer(buffer);

    /*
     * Release the lmgr tuple lock, if we had it.
     */
    if have_tuple_lock {
        UnlockTupleTuplock(relation, &raw const tp.t_self, LockTupleExclusive);
    }

    pgstat_count_heap_delete(relation);

    if !old_key_tuple.is_null() && old_key_copied {
        heap_freetuple(old_key_tuple);
    }

    TM_Ok
}

/*
 *	simple_heap_delete - delete a tuple
 *
 * This routine may be used to delete a tuple when concurrent updates of
 * the target tuple are not expected (for example, because we have a lock
 * on the relation associated with the tuple).  Any failure is reported
 * via ereport().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn simple_heap_delete(relation: Relation, tid: *const ItemPointerData) {
    pg_func!(simple_heap_delete);
    let result: TM_Result;
    /* filled in by heap_delete on failure only */
    let mut tmfd: MaybeUninit<TM_FailureData> = MaybeUninit::uninit();

    result = heap_delete(
        relation,
        tid,
        GetCurrentCommandId(true),
        0,
        InvalidSnapshot,
        true, /* wait for commit */
        tmfd.as_mut_ptr(),
    );
    match result {
        TM_SelfModified => {
            /* Tuple was already updated in current command? */
            elog!(ERROR, "tuple already updated by self");
        }

        TM_Ok => { /* done successfully */ }

        TM_Updated => {
            elog!(ERROR, "tuple concurrently updated");
        }

        TM_Deleted => {
            elog!(ERROR, "tuple concurrently deleted");
        }

        _ => {
            elog!(ERROR, "unrecognized heap_delete status: %u", result);
        }
    }
}

/*
 *	heap_update - replace a tuple
 *
 * See table_tuple_update() for an explanation of the parameters, except that
 * this routine directly takes a tuple rather than a slot.
 *
 * In the failure cases, the routine fills *tmfd with the tuple's t_ctid,
 * t_xmax (resolving a possible MultiXact, if necessary), and t_cmax (the last
 * only for TM_SelfModified, since we cannot obtain cmax from a combo CID
 * generated by another transaction).
 */
#[unsafe(no_mangle)]
#[allow(clippy::manual_swap)] /* the C's three assignments of vmbuffers[], kept */
pub unsafe extern "C" fn heap_update(
    relation: Relation,
    otid: *const ItemPointerData,
    newtup: HeapTuple,
    mut cid: CommandId,
    options: uint32,
    crosscheck: Snapshot,
    wait: bool,
    tmfd: *mut TM_FailureData,
    lockmode: *mut LockTupleMode,
    update_indexes: *mut TU_UpdateIndexes,
) -> TM_Result {
    pg_func!(heap_update);
    let mut result: TM_Result;
    let xid: TransactionId = GetCurrentTransactionId();
    let hot_attrs: *mut Bitmapset;
    let sum_attrs: *mut Bitmapset;
    let key_attrs: *mut Bitmapset;
    let id_attrs: *mut Bitmapset;
    let mut interesting_attrs: *mut Bitmapset;
    let modified_attrs: *mut Bitmapset;
    let lp: ItemId;
    /* uninitialized in the C; every field is assigned below */
    let mut oldtup: HeapTupleData = zeroed();
    let heaptup: HeapTuple;
    let old_key_tuple: HeapTuple;
    let mut old_key_copied: bool = false;
    let walLogical: bool = (options & TABLE_UPDATE_NO_LOGICAL as uint32) == 0;
    let page: Page;
    let newpage: Page;
    let block: BlockNumber;
    let mxact_status: MultiXactStatus;
    let buffer: Buffer;
    let newbuf: Buffer;
    let mut vmbuffer: Buffer = InvalidBuffer;
    let mut vmbuffer_new: Buffer = InvalidBuffer;
    let mut unlock_vmbuffer: bool = false;
    let mut unlock_vmbuffer_new: bool = false;
    let need_toast: bool;
    let mut newtupsize: Size;
    let mut pagefree: Size;
    let mut have_tuple_lock: bool = false;
    /* uninitialized in the C; set by HeapTupleHeaderAdjustCmax */
    let mut iscombo: bool = false;
    let mut use_hot_update: bool = false;
    let mut summarized_update: bool = false;
    let key_intact: bool;
    let clear_all_visible: bool;
    let clear_all_visible_new: bool;
    let mut vmbuffer_modified: bool = false;
    let mut vmbuffer_new_modified: bool = false;
    let mut checked_lockers: bool;
    let mut locker_remains: bool;
    let mut id_has_external: bool = false;
    let xmax_new_tuple: TransactionId;
    /* uninitialized in the C; set by compute_new_xmax_infomask */
    let mut xmax_old_tuple: TransactionId = 0;
    /* uninitialized in the C; set by compute_new_xmax_infomask */
    let mut infomask_old_tuple: uint16 = 0;
    /* uninitialized in the C; set by compute_new_xmax_infomask */
    let mut infomask2_old_tuple: uint16 = 0;
    /* uninitialized in the C; set below or by GetMultiXactIdHintBits */
    let mut infomask_new_tuple: uint16 = 0;
    /* uninitialized in the C; set below or by GetMultiXactIdHintBits */
    let mut infomask2_new_tuple: uint16 = 0;

    /*
     * The C initializes old_key_tuple (= NULL), clear_all_visible and
     * clear_all_visible_new (= false) and assigns each again before any read;
     * here each is assigned once, where the C assigns it.
     */

    Assert!(ItemPointerIsValid(otid));

    /* Cheap, simplistic check that the tuple matches the rel's rowtype. */
    Assert!(
        HeapTupleHeaderGetNatts((*newtup).t_data)
            <= RelationGetNumberOfAttributes(relation) as c_int
    );

    AssertHasSnapshotForToast(relation);

    /*
     * Forbid this during a parallel operation, lest it allocate a combo CID.
     * Other workers might need that combo CID for visibility checks, and we
     * have no provision for broadcasting it to them.
     */
    if IsInParallelMode() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TRANSACTION_STATE),
            errmsg!("cannot update tuples during a parallel operation")
        );
    }

    /* #ifdef USE_ASSERT_CHECKING */
    if ASSERT_CHECKING {
        check_lock_if_inplace_updateable_rel(relation, otid, newtup);
    }
    /* #endif */

    /*
     * Fetch the list of attributes to be checked for various operations.
     *
     * For HOT considerations, this is wasted effort if we fail to update or
     * have to put the new tuple on a different page.  But we must compute the
     * list before obtaining buffer lock --- in the worst case, if we are
     * doing an update on one of the relevant system catalogs, we could
     * deadlock if we try to fetch the list later.  In any case, the relcache
     * caches the data so this is usually pretty cheap.
     *
     * We also need columns used by the replica identity and columns that are
     * considered the "key" of rows in the table.
     *
     * Note that we get copies of each bitmap, so we need not worry about
     * relcache flush happening midway through.
     */
    hot_attrs = RelationGetIndexAttrBitmap(relation, INDEX_ATTR_BITMAP_HOT_BLOCKING);
    sum_attrs = RelationGetIndexAttrBitmap(relation, INDEX_ATTR_BITMAP_SUMMARIZED);
    key_attrs = RelationGetIndexAttrBitmap(relation, INDEX_ATTR_BITMAP_KEY);
    id_attrs = RelationGetIndexAttrBitmap(relation, INDEX_ATTR_BITMAP_IDENTITY_KEY);
    interesting_attrs = null_mut();
    interesting_attrs = bms_add_members(interesting_attrs, hot_attrs);
    interesting_attrs = bms_add_members(interesting_attrs, sum_attrs);
    interesting_attrs = bms_add_members(interesting_attrs, key_attrs);
    interesting_attrs = bms_add_members(interesting_attrs, id_attrs);

    block = ItemPointerGetBlockNumber(otid);
    INJECTION_POINT(c"heap_update-before-pin".as_ptr(), null_mut());
    buffer = ReadBuffer(relation, block);
    page = BufferGetPage(buffer);

    /*
     * Before locking the buffer, pin the visibility map page if it appears to
     * be necessary.  Since we haven't got the lock yet, someone else might be
     * in the middle of changing this, so we'll need to recheck after we have
     * the lock.
     */
    if PageIsAllVisible(page) {
        visibilitymap_pin(relation, block, &raw mut vmbuffer);
    }

    LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE);

    lp = PageGetItemId(page, ItemPointerGetOffsetNumber(otid));

    /*
     * Usually, a buffer pin and/or snapshot blocks pruning of otid, ensuring
     * we see LP_NORMAL here.  When the otid origin is a syscache, we may have
     * neither a pin nor a snapshot.  Hence, we may see other LP_ states, each
     * of which indicates concurrent pruning.
     *
     * Failing with TM_Updated would be most accurate.  However, unlike other
     * TM_Updated scenarios, we don't know the successor ctid in LP_UNUSED and
     * LP_DEAD cases.  While the distinction between TM_Updated and TM_Deleted
     * does matter to SQL statements UPDATE and MERGE, those SQL statements
     * hold a snapshot that ensures LP_NORMAL.  Hence, the choice between
     * TM_Updated and TM_Deleted affects only the wording of error messages.
     * Settle on TM_Deleted, for two reasons.  First, it avoids complicating
     * the specification of when tmfd->ctid is valid.  Second, it creates
     * error log evidence that we took this branch.
     *
     * Since it's possible to see LP_UNUSED at otid, it's also possible to see
     * LP_NORMAL for a tuple that replaced LP_UNUSED.  If it's a tuple for an
     * unrelated row, we'll fail with "duplicate key value violates unique".
     * XXX if otid is the live, newer version of the newtup row, we'll discard
     * changes originating in versions of this catalog row after the version
     * the caller got from syscache.  See syscache-update-pruned.spec.
     */
    if !ItemIdIsNormal(lp) {
        Assert!(RelationSupportsSysCache(RelationGetRelid(relation)));

        UnlockReleaseBuffer(buffer);
        Assert!(!have_tuple_lock);
        if vmbuffer != InvalidBuffer {
            ReleaseBuffer(vmbuffer);
        }
        (*tmfd).ctid = *otid;
        (*tmfd).xmax = InvalidTransactionId;
        (*tmfd).cmax = InvalidCommandId;
        *update_indexes = TU_None;

        bms_free(hot_attrs);
        bms_free(sum_attrs);
        bms_free(key_attrs);
        bms_free(id_attrs);
        /* modified_attrs not yet initialized */
        bms_free(interesting_attrs);
        return TM_Deleted;
    }

    /*
     * Fill in enough data in oldtup for HeapDetermineColumnsInfo to work
     * properly.
     */
    oldtup.t_tableOid = RelationGetRelid(relation);
    oldtup.t_data = PageGetItem(page, lp) as HeapTupleHeader;
    oldtup.t_len = ItemIdGetLength(lp) as uint32;
    oldtup.t_self = *otid;

    /* the new tuple is ready, except for this: */
    (*newtup).t_tableOid = RelationGetRelid(relation);

    /*
     * Determine columns modified by the update.  Additionally, identify
     * whether any of the unmodified replica identity key attributes in the
     * old tuple is externally stored or not.  This is required because for
     * such attributes the flattened value won't be WAL logged as part of the
     * new tuple so we must include it as part of the old_key_tuple.  See
     * ExtractReplicaIdentity.
     */
    modified_attrs = HeapDetermineColumnsInfo(
        relation,
        interesting_attrs,
        id_attrs,
        &raw mut oldtup,
        newtup,
        &raw mut id_has_external,
    );

    /*
     * If we're not updating any "key" column, we can grab a weaker lock type.
     * This allows for more concurrency when we are running simultaneously
     * with foreign key checks.
     *
     * Note that if a column gets detoasted while executing the update, but
     * the value ends up being the same, this test will fail and we will use
     * the stronger lock.  This is acceptable; the important case to optimize
     * is updates that don't manipulate key columns, not those that
     * serendipitously arrive at the same key values.
     */
    if !bms_overlap(modified_attrs, key_attrs) {
        *lockmode = LockTupleNoKeyExclusive;
        mxact_status = MultiXactStatusNoKeyUpdate;
        key_intact = true;

        /*
         * If this is the first possibly-multixact-able operation in the
         * current transaction, set my per-backend OldestMemberMXactId
         * setting. We can be certain that the transaction will never become a
         * member of any older MultiXactIds than that.  (We have to do this
         * even if we end up just using our own TransactionId below, since
         * some other backend could incorporate our XID into a MultiXact
         * immediately afterwards.)
         */
        MultiXactIdSetOldestMember();
    } else {
        *lockmode = LockTupleExclusive;
        mxact_status = MultiXactStatusUpdate;
        key_intact = false;
    }

    /*
     * Note: beyond this point, use oldtup not otid to refer to old tuple.
     * otid may very well point at newtup->t_self, which we will overwrite
     * with the new tuple's location, so there's great risk of confusion if we
     * use otid anymore.
     */

    /* l2: (each "goto l2" below is a "continue 'l2") */
    'l2: loop {
        checked_lockers = false;
        locker_remains = false;
        result = HeapTupleSatisfiesUpdate(&raw mut oldtup, cid, buffer);

        /* see below about the "no wait" case */
        Assert!(result != TM_BeingModified || wait);

        if result == TM_Invisible {
            UnlockReleaseBuffer(buffer);
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("attempted to update invisible tuple")
            );
        } else if result == TM_BeingModified && wait {
            let xwait: TransactionId;
            let infomask: uint16;
            let mut can_continue: bool = false;

            /*
             * XXX note that we don't consider the "no wait" case here.  This
             * isn't a problem currently because no caller uses that case, but it
             * should be fixed if such a caller is introduced.  It wasn't a
             * problem previously because this code would always wait, but now
             * that some tuple locks do not conflict with one of the lock modes we
             * use, it is possible that this case is interesting to handle
             * specially.
             *
             * This may cause failures with third-party code that calls
             * heap_update directly.
             */

            /* must copy state data before unlocking buffer */
            xwait = HeapTupleHeaderGetRawXmax(oldtup.t_data);
            infomask = (*oldtup.t_data).t_infomask;

            /*
             * Now we have to do something about the existing locker.  If it's a
             * multi, sleep on it; we might be awakened before it is completely
             * gone (or even not sleep at all in some cases); we need to preserve
             * it as locker, unless it is gone completely.
             *
             * If it's not a multi, we need to check for sleeping conditions
             * before actually going to sleep.  If the update doesn't conflict
             * with the locks, we just continue without sleeping (but making sure
             * it is preserved).
             *
             * Before sleeping, we need to acquire tuple lock to establish our
             * priority for the tuple (see heap_lock_tuple).  LockTuple will
             * release us when we are next-in-line for the tuple.  Note we must
             * not acquire the tuple lock until we're sure we're going to sleep;
             * otherwise we're open for race conditions with other transactions
             * holding the tuple lock which sleep on us.
             *
             * If we are forced to "start over" below, we keep the tuple lock;
             * this arranges that we stay at the head of the line while rechecking
             * tuple state.
             */
            if (infomask as c_int & HEAP_XMAX_IS_MULTI) != 0 {
                let update_xact: TransactionId;
                /* uninitialized in the C; set by MultiXactIdWait */
                let mut remain: c_int = 0;
                let mut current_is_member: bool = false;

                if DoesMultiXactIdConflict(
                    xwait as MultiXactId,
                    infomask,
                    *lockmode,
                    &raw mut current_is_member,
                ) {
                    LockBuffer(buffer, BUFFER_LOCK_UNLOCK);

                    /*
                     * Acquire the lock, if necessary (but skip it when we're
                     * requesting a lock and already have one; avoids deadlock).
                     */
                    if !current_is_member {
                        heap_acquire_tuplock(
                            relation,
                            &raw const oldtup.t_self,
                            *lockmode,
                            LockWaitBlock,
                            &raw mut have_tuple_lock,
                        );
                    }

                    /* wait for multixact */
                    MultiXactIdWait(
                        xwait as MultiXactId,
                        mxact_status,
                        infomask,
                        relation,
                        &raw const oldtup.t_self,
                        XLTW_Update,
                        &raw mut remain,
                    );
                    checked_lockers = true;
                    locker_remains = remain != 0;
                    LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE);

                    /*
                     * If xwait had just locked the tuple then some other xact
                     * could update this tuple before we get to this point.  Check
                     * for xmax change, and start over if so.
                     */
                    if xmax_infomask_changed((*oldtup.t_data).t_infomask, infomask)
                        || !TransactionIdEquals(HeapTupleHeaderGetRawXmax(oldtup.t_data), xwait)
                    {
                        continue 'l2;
                    }
                }

                /*
                 * Note that the multixact may not be done by now.  It could have
                 * surviving members; our own xact or other subxacts of this
                 * backend, and also any other concurrent transaction that locked
                 * the tuple with LockTupleKeyShare if we only got
                 * LockTupleNoKeyExclusive.  If this is the case, we have to be
                 * careful to mark the updated tuple with the surviving members in
                 * Xmax.
                 *
                 * Note that there could have been another update in the
                 * MultiXact. In that case, we need to check whether it committed
                 * or aborted. If it aborted we are safe to update it again;
                 * otherwise there is an update conflict, and we have to return
                 * TableTuple{Deleted, Updated} below.
                 *
                 * In the LockTupleExclusive case, we still need to preserve the
                 * surviving members: those would include the tuple locks we had
                 * before this one, which are important to keep in case this
                 * subxact aborts.
                 */
                if !HEAP_XMAX_IS_LOCKED_ONLY((*oldtup.t_data).t_infomask) {
                    update_xact = HeapTupleGetUpdateXid(oldtup.t_data);
                } else {
                    update_xact = InvalidTransactionId;
                }

                if !TransactionIdIsValid(update_xact) {
                    /* no UPDATE in the MultiXact */
                    can_continue = true;
                } else {
                    /*
                     * There was another UPDATE.  Did it abort?
                     *
                     * Note: We check !TransactionIdDidCommit() instead of
                     * TransactionIdDidAbort(), to treat crashed transactions as
                     * aborted.  No TransactionIdIsInProgress() call is needed
                     * here, because the MultiXactIdWait() call above already
                     * waited for it to finish.
                     */
                    if !TransactionIdDidCommit(update_xact) {
                        can_continue = true;
                    }
                }
            } else if TransactionIdIsCurrentTransactionId(xwait) {
                /*
                 * The only locker is ourselves; we can avoid grabbing the tuple
                 * lock here, but must preserve our locking information.
                 */
                checked_lockers = true;
                locker_remains = true;
                can_continue = true;
            } else if HEAP_XMAX_IS_KEYSHR_LOCKED(infomask) && key_intact {
                /*
                 * If it's just a key-share locker, and we're not changing the key
                 * columns, we don't need to wait for it to end; but we need to
                 * preserve it as locker.
                 */
                checked_lockers = true;
                locker_remains = true;
                can_continue = true;
            } else {
                /*
                 * Wait for regular transaction to end; but first, acquire tuple
                 * lock.
                 */
                LockBuffer(buffer, BUFFER_LOCK_UNLOCK);
                heap_acquire_tuplock(
                    relation,
                    &raw const oldtup.t_self,
                    *lockmode,
                    LockWaitBlock,
                    &raw mut have_tuple_lock,
                );
                XactLockTableWait(xwait, relation, &raw const oldtup.t_self, XLTW_Update);
                checked_lockers = true;
                LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE);

                /*
                 * xwait is done, but if xwait had just locked the tuple then some
                 * other xact could update this tuple before we get to this point.
                 * Check for xmax change, and start over if so.
                 */
                if xmax_infomask_changed((*oldtup.t_data).t_infomask, infomask)
                    || !TransactionIdEquals(xwait, HeapTupleHeaderGetRawXmax(oldtup.t_data))
                {
                    continue 'l2;
                }

                /* Otherwise check if it committed or aborted */
                UpdateXmaxHintBits(oldtup.t_data, buffer, xwait);
                if ((*oldtup.t_data).t_infomask as c_int & HEAP_XMAX_INVALID) != 0 {
                    can_continue = true;
                }
            }

            if can_continue {
                result = TM_Ok;
            } else if !ItemPointerEquals(
                &raw const oldtup.t_self,
                &raw const (*oldtup.t_data).t_ctid,
            ) {
                result = TM_Updated;
            } else {
                result = TM_Deleted;
            }
        }

        /* Sanity check the result HeapTupleSatisfiesUpdate() and the logic above */
        if result != TM_Ok {
            Assert!(
                result == TM_SelfModified
                    || result == TM_Updated
                    || result == TM_Deleted
                    || result == TM_BeingModified
            );
            Assert!(((*oldtup.t_data).t_infomask as c_int & HEAP_XMAX_INVALID) == 0);
            Assert!(
                result != TM_Updated
                    || !ItemPointerEquals(
                        &raw const oldtup.t_self,
                        &raw const (*oldtup.t_data).t_ctid
                    )
            );
        }

        if crosscheck != InvalidSnapshot && result == TM_Ok {
            /* Perform additional check for transaction-snapshot mode RI updates */
            if !HeapTupleSatisfiesVisibility(&raw mut oldtup, crosscheck, buffer) {
                result = TM_Updated;
            }
        }

        if result != TM_Ok {
            (*tmfd).ctid = (*oldtup.t_data).t_ctid;
            (*tmfd).xmax = HeapTupleHeaderGetUpdateXid(oldtup.t_data);
            if result == TM_SelfModified {
                (*tmfd).cmax = HeapTupleHeaderGetCmax(oldtup.t_data);
            } else {
                (*tmfd).cmax = InvalidCommandId;
            }
            UnlockReleaseBuffer(buffer);
            if have_tuple_lock {
                UnlockTupleTuplock(relation, &raw const oldtup.t_self, *lockmode);
            }
            if vmbuffer != InvalidBuffer {
                ReleaseBuffer(vmbuffer);
            }
            *update_indexes = TU_None;

            bms_free(hot_attrs);
            bms_free(sum_attrs);
            bms_free(key_attrs);
            bms_free(id_attrs);
            bms_free(modified_attrs);
            bms_free(interesting_attrs);
            return result;
        }

        /*
         * If we didn't pin the visibility map page and the page has become all
         * visible while we were busy locking the buffer, or during some
         * subsequent window during which we had it unlocked, we'll have to unlock
         * and re-lock, to avoid holding the buffer lock across an I/O.  That's a
         * bit unfortunate, especially since we'll now have to recheck whether the
         * tuple has been locked or updated under us, but hopefully it won't
         * happen very often.
         */
        if vmbuffer == InvalidBuffer && PageIsAllVisible(page) {
            LockBuffer(buffer, BUFFER_LOCK_UNLOCK);
            visibilitymap_pin(relation, block, &raw mut vmbuffer);
            LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE);
            continue 'l2;
        }
        break;
    }

    /* Fill in transaction status data */

    /*
     * If the tuple we're updating is locked, we need to preserve the locking
     * info in the old tuple's Xmax.  Prepare a new Xmax value for this.
     */
    compute_new_xmax_infomask(
        HeapTupleHeaderGetRawXmax(oldtup.t_data),
        (*oldtup.t_data).t_infomask,
        (*oldtup.t_data).t_infomask2,
        xid,
        *lockmode,
        true,
        &raw mut xmax_old_tuple,
        &raw mut infomask_old_tuple,
        &raw mut infomask2_old_tuple,
    );

    /*
     * And also prepare an Xmax value for the new copy of the tuple.  If there
     * was no xmax previously, or there was one but all lockers are now gone,
     * then use InvalidTransactionId; otherwise, get the xmax from the old
     * tuple.  (In rare cases that might also be InvalidTransactionId and yet
     * not have the HEAP_XMAX_INVALID bit set; that's fine.)
     */
    if ((*oldtup.t_data).t_infomask as c_int & HEAP_XMAX_INVALID) != 0
        || HEAP_LOCKED_UPGRADED((*oldtup.t_data).t_infomask)
        || (checked_lockers && !locker_remains)
    {
        xmax_new_tuple = InvalidTransactionId;
    } else {
        xmax_new_tuple = HeapTupleHeaderGetRawXmax(oldtup.t_data);
    }

    if !TransactionIdIsValid(xmax_new_tuple) {
        infomask_new_tuple = HEAP_XMAX_INVALID as uint16;
        infomask2_new_tuple = 0;
    } else {
        /*
         * If we found a valid Xmax for the new tuple, then the infomask bits
         * to use on the new tuple depend on what was there on the old one.
         * Note that since we're doing an update, the only possibility is that
         * the lockers had FOR KEY SHARE lock.
         */
        if ((*oldtup.t_data).t_infomask as c_int & HEAP_XMAX_IS_MULTI) != 0 {
            GetMultiXactIdHintBits(
                xmax_new_tuple,
                &raw mut infomask_new_tuple,
                &raw mut infomask2_new_tuple,
            );
        } else {
            infomask_new_tuple = (HEAP_XMAX_KEYSHR_LOCK | HEAP_XMAX_LOCK_ONLY) as uint16;
            infomask2_new_tuple = 0;
        }
    }

    /*
     * Prepare the new tuple with the appropriate initial values of Xmin and
     * Xmax, as well as initial infomask bits as computed above.
     *
     * Don't need to unset HEAP_IS_DATUM, it's part of HEAP_XACT_MASK.
     */
    /* uint16 &= int, |= int: computed in int and truncated, as in the C */
    (*(*newtup).t_data).t_infomask =
        ((*(*newtup).t_data).t_infomask as c_int & !HEAP_XACT_MASK) as uint16;
    (*(*newtup).t_data).t_infomask2 =
        ((*(*newtup).t_data).t_infomask2 as c_int & !HEAP2_XACT_MASK) as uint16;
    HeapTupleHeaderSetXmin((*newtup).t_data, xid);
    HeapTupleHeaderSetCmin((*newtup).t_data, cid);
    (*(*newtup).t_data).t_infomask = ((*(*newtup).t_data).t_infomask as c_int
        | (HEAP_UPDATED | infomask_new_tuple as c_int))
        as uint16;
    (*(*newtup).t_data).t_infomask2 |= infomask2_new_tuple;
    HeapTupleHeaderSetXmax((*newtup).t_data, xmax_new_tuple);

    /*
     * Replace cid with a combo CID if necessary.  Note that we already put
     * the plain cid into the new tuple.
     */
    HeapTupleHeaderAdjustCmax(oldtup.t_data, &raw mut cid, &raw mut iscombo);

    /*
     * If the toaster needs to be activated, OR if the new tuple will not fit
     * on the same page as the old, then we need to release the content lock
     * (but not the pin!) on the old tuple's buffer while we are off doing
     * TOAST and/or table-file-extension work.  We must mark the old tuple to
     * show that it's locked, else other processes may try to update it
     * themselves.
     *
     * We need to invoke the toaster if there are already any out-of-line
     * toasted values present, or if the new tuple is over-threshold.
     */
    if (*(*relation).rd_rel).relkind != RELKIND_RELATION as c_char
        && (*(*relation).rd_rel).relkind != RELKIND_MATVIEW as c_char
    {
        /* toast table entries should never be recursively toasted */
        Assert!(!HeapTupleHasExternal(&raw const oldtup));
        Assert!(!HeapTupleHasExternal(newtup));
        need_toast = false;
    } else {
        need_toast = HeapTupleHasExternal(&raw const oldtup)
            || HeapTupleHasExternal(newtup)
            || (*newtup).t_len as Size > TOAST_TUPLE_THRESHOLD;
    }

    pagefree = PageGetHeapFreeSpace(page);

    newtupsize = MAXALIGN((*newtup).t_len as usize);

    if need_toast || newtupsize > pagefree {
        /* uninitialized in the C; set by compute_new_xmax_infomask */
        let mut xmax_lock_old_tuple: TransactionId = 0;
        /* uninitialized in the C; set by compute_new_xmax_infomask */
        let mut infomask_lock_old_tuple: uint16 = 0;
        /* uninitialized in the C; set by compute_new_xmax_infomask */
        let mut infomask2_lock_old_tuple: uint16 = 0;
        let mut cleared_all_frozen: bool = false;

        /*
         * To prevent concurrent sessions from updating the tuple, we have to
         * temporarily mark it locked, while we release the page-level lock.
         *
         * To satisfy the rule that any xid potentially appearing in a buffer
         * written out to disk, we unfortunately have to WAL log this
         * temporary modification.  We can reuse xl_heap_lock for this
         * purpose.  If we crash/error before following through with the
         * actual update, xmax will be of an aborted transaction, allowing
         * other sessions to proceed.
         */

        /*
         * Compute xmax / infomask appropriate for locking the tuple. This has
         * to be done separately from the combo that's going to be used for
         * updating, because the potentially created multixact would otherwise
         * be wrong.
         */
        compute_new_xmax_infomask(
            HeapTupleHeaderGetRawXmax(oldtup.t_data),
            (*oldtup.t_data).t_infomask,
            (*oldtup.t_data).t_infomask2,
            xid,
            *lockmode,
            false,
            &raw mut xmax_lock_old_tuple,
            &raw mut infomask_lock_old_tuple,
            &raw mut infomask2_lock_old_tuple,
        );

        Assert!(HEAP_XMAX_IS_LOCKED_ONLY(infomask_lock_old_tuple));

        if PageIsAllVisible(page) {
            LockBuffer(vmbuffer, BUFFER_LOCK_EXCLUSIVE);
            unlock_vmbuffer = true;
        }

        START_CRIT_SECTION();

        /* Clear obsolete visibility flags ... */
        /* uint16 &= int: computed in int and truncated, as in the C */
        (*oldtup.t_data).t_infomask =
            ((*oldtup.t_data).t_infomask as c_int & !(HEAP_XMAX_BITS | HEAP_MOVED)) as uint16;
        (*oldtup.t_data).t_infomask2 =
            ((*oldtup.t_data).t_infomask2 as c_int & !HEAP_KEYS_UPDATED) as uint16;
        HeapTupleClearHotUpdated(&raw const oldtup);
        /* ... and store info about transaction updating this tuple */
        Assert!(TransactionIdIsValid(xmax_lock_old_tuple));
        HeapTupleHeaderSetXmax(oldtup.t_data, xmax_lock_old_tuple);
        (*oldtup.t_data).t_infomask |= infomask_lock_old_tuple;
        (*oldtup.t_data).t_infomask2 |= infomask2_lock_old_tuple;
        HeapTupleHeaderSetCmax(oldtup.t_data, cid, iscombo);

        /* temporarily make it look not-updated, but locked */
        (*oldtup.t_data).t_ctid = oldtup.t_self;

        /*
         * Clear all-frozen bit on visibility map if needed. We could
         * immediately reset ALL_VISIBLE, but given that the WAL logging
         * overhead would be unchanged, that doesn't seem necessarily
         * worthwhile.
         */
        if PageIsAllVisible(page) {
            /* It's possible all-frozen was already clear */
            if visibilitymap_clear(relation, block, vmbuffer, VISIBILITYMAP_ALL_FROZEN as uint8) {
                cleared_all_frozen = true;
            }
        }

        MarkBufferDirty(buffer);

        if RelationNeedsWAL(relation) {
            /* uninitialized in the C; its 8 bytes are all assigned below */
            let mut xlrec: xl_heap_lock = zeroed();
            let recptr: XLogRecPtr;

            XLogBeginInsert();
            XLogRegisterBuffer(
                HEAP_LOCK_BLKREF_HEAP as uint8,
                buffer,
                REGBUF_STANDARD as uint8,
            );

            xlrec.offnum = ItemPointerGetOffsetNumber(&raw const oldtup.t_self);
            xlrec.xmax = xmax_lock_old_tuple;
            xlrec.infobits_set =
                compute_infobits((*oldtup.t_data).t_infomask, (*oldtup.t_data).t_infomask2);
            xlrec.flags = (if cleared_all_frozen {
                XLH_LOCK_ALL_FROZEN_CLEARED
            } else {
                0
            }) as uint8;
            XLogRegisterData(&raw const xlrec as *const c_void, SizeOfHeapLock as uint32);

            if cleared_all_frozen {
                XLogRegisterBuffer(HEAP_LOCK_BLKREF_VM as uint8, vmbuffer, 0);
            }

            recptr = XLogInsert(RM_HEAP_ID as RmgrId, XLOG_HEAP_LOCK as uint8);
            PageSetLSN(page, recptr);

            if cleared_all_frozen {
                PageSetLSN(BufferGetPage(vmbuffer), recptr);
            }
        }

        END_CRIT_SECTION();

        /* release VM lock first, since it covers many heap blocks */
        if unlock_vmbuffer {
            LockBuffer(vmbuffer, BUFFER_LOCK_UNLOCK);
        }
        unlock_vmbuffer = false;

        LockBuffer(buffer, BUFFER_LOCK_UNLOCK);

        /*
         * Let the toaster do its thing, if needed.
         *
         * Note: below this point, heaptup is the data we actually intend to
         * store into the relation; newtup is the caller's original untoasted
         * data.
         */
        if need_toast {
            /*
             * If logical decoding is not needed, suppress it for the TOAST
             * tuples too. We never skip the FSM here.
             */
            heaptup = heap_toast_insert_or_update(
                relation,
                newtup,
                &raw mut oldtup,
                if walLogical {
                    0
                } else {
                    HEAP_INSERT_NO_LOGICAL as uint32
                },
            );
            newtupsize = MAXALIGN((*heaptup).t_len as usize);
        } else {
            heaptup = newtup;
        }

        /*
         * Now, do we need a new page for the tuple, or not?  This is a bit
         * tricky since someone else could have added tuples to the page while
         * we weren't looking.  We have to recheck the available space after
         * reacquiring the buffer lock.  But don't bother to do that if the
         * former amount of free space is still not enough; it's unlikely
         * there's more free now than before.
         *
         * What's more, if we need to get a new page, we will need to acquire
         * buffer locks on both old and new pages.  To avoid deadlock against
         * some other backend trying to get the same two locks in the other
         * order, we must be consistent about the order we get the locks in.
         * We use the rule "lock the lower-numbered page of the relation
         * first".  To implement this, we must do RelationGetBufferForTuple
         * while not holding the lock on the old page, and we must rely on it
         * to get the locks on both pages in the correct order.
         *
         * Another consideration is that we need visibility map page pin(s) if
         * we will have to clear the all-visible flag on either page.  If we
         * call RelationGetBufferForTuple, we rely on it to acquire any such
         * pins; but if we don't, we have to handle that here.  Hence we need
         * a loop.
         */
        loop {
            if newtupsize > pagefree {
                /* It doesn't fit, must use RelationGetBufferForTuple. */
                newbuf = RelationGetBufferForTuple(
                    relation,
                    (*heaptup).t_len as Size,
                    buffer,
                    0,
                    null_mut(),
                    &raw mut vmbuffer_new,
                    &raw mut vmbuffer,
                    0,
                );
                /* We're all done. */
                break;
            }
            /* Acquire VM page pin if needed and we don't have it. */
            if vmbuffer == InvalidBuffer && PageIsAllVisible(page) {
                visibilitymap_pin(relation, block, &raw mut vmbuffer);
            }
            /* Re-acquire the lock on the old tuple's page. */
            LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE);
            /* Re-check using the up-to-date free space */
            pagefree = PageGetHeapFreeSpace(page);
            if newtupsize > pagefree || (vmbuffer == InvalidBuffer && PageIsAllVisible(page)) {
                /*
                 * Rats, it doesn't fit anymore, or somebody just now set the
                 * all-visible flag.  We must now unlock and loop to avoid
                 * deadlock.  Fortunately, this path should seldom be taken.
                 */
                LockBuffer(buffer, BUFFER_LOCK_UNLOCK);
            } else {
                /* We're all done. */
                newbuf = buffer;
                break;
            }
        }
    } else {
        /* No TOAST work needed, and it'll fit on same page */
        newbuf = buffer;
        heaptup = newtup;
    }

    newpage = BufferGetPage(newbuf);

    /*
     * We're about to do the actual update -- check for conflict first, to
     * avoid possibly having to roll back work we've just done.
     *
     * This is safe without a recheck as long as there is no possibility of
     * another process scanning the pages between this check and the update
     * being visible to the scan (i.e., exclusive buffer content lock(s) are
     * continuously held from this point until the tuple update is visible).
     *
     * For the new tuple the only check needed is at the relation level, but
     * since both tuples are in the same relation and the check for oldtup
     * will include checking the relation level, there is no benefit to a
     * separate check for the new tuple.
     */
    CheckForSerializableConflictIn(
        relation,
        &raw const oldtup.t_self,
        BufferGetBlockNumber(buffer),
    );

    /*
     * At this point newbuf and buffer are both pinned and locked, and newbuf
     * has enough space for the new tuple.  If they are the same buffer, only
     * one pin is held.
     */

    if newbuf == buffer {
        /*
         * Since the new tuple is going into the same page, we might be able
         * to do a HOT update.  Check if any of the index columns have been
         * changed.
         */
        if !bms_overlap(modified_attrs, hot_attrs) {
            use_hot_update = true;

            /*
             * If none of the columns that are used in hot-blocking indexes
             * were updated, we can apply HOT, but we do still need to check
             * if we need to update the summarizing indexes, and update those
             * indexes if the columns were updated, or we may fail to detect
             * e.g. value bound changes in BRIN minmax indexes.
             */
            if bms_overlap(modified_attrs, sum_attrs) {
                summarized_update = true;
            }
        }
    } else {
        /* Set a hint that the old page could use prune/defrag */
        PageSetFull(page);
    }

    /*
     * Compute replica identity tuple before entering the critical section so
     * we don't PANIC upon a memory allocation failure.
     * ExtractReplicaIdentity() will return NULL if nothing needs to be
     * logged.  Pass old key required as true only if the replica identity key
     * columns are modified or it has external data.
     */
    old_key_tuple = ExtractReplicaIdentity(
        relation,
        &raw mut oldtup,
        bms_overlap(modified_attrs, id_attrs) || id_has_external,
        &raw mut old_key_copied,
    );

    clear_all_visible = PageIsAllVisible(page);
    clear_all_visible_new = newbuf != buffer && PageIsAllVisible(newpage);

    /*
     * Clear PD_ALL_VISIBLE flags and reset visibility map bits for any heap
     * pages that were all-visible. If there are two heap pages, we may need
     * to clear VM bits for both.
     */
    if clear_all_visible && clear_all_visible_new && vmbuffer_new == vmbuffer {
        /*
         * This is the more complicated case: both the new and old heap pages
         * are all-visible and both their VM bits are on the same page of the
         * VM, so we register a single VM buffer as HEAP_UPDATE_BLKREF_VM_NEW
         * in the WAL record. We must be careful to only lock and register one
         * buffer, even though we modify it twice -- once for each heap
         * block's VM bits.
         */
        LockBuffer(vmbuffer_new, BUFFER_LOCK_EXCLUSIVE);
        unlock_vmbuffer_new = true;

        /* We will not lock or attempt to modify old VM buffer */
    } else {
        /*
         * In all the remaining cases, we will clear at most one heap block's
         * VM bits per VM page.
         */
        let mut vmbuffers: [Buffer; 2] = [
            if clear_all_visible {
                vmbuffer
            } else {
                InvalidBuffer
            },
            if clear_all_visible_new {
                vmbuffer_new
            } else {
                InvalidBuffer
            },
        ];

        /*
         * When both pages need different VM pages cleared, acquire the VM
         * buffer locks in VM block order to avoid deadlocks between backends
         * updating tuples in opposite directions across VM pages.
         */
        if clear_all_visible
            && clear_all_visible_new
            && BufferGetBlockNumber(vmbuffers[0]) > BufferGetBlockNumber(vmbuffers[1])
        {
            let swap: Buffer = vmbuffers[0];

            vmbuffers[0] = vmbuffers[1];
            vmbuffers[1] = swap;
        }

        Assert!(
            (!BufferIsValid(vmbuffers[0]) && !BufferIsValid(vmbuffers[1]))
                || vmbuffers[0] != vmbuffers[1]
        );

        if BufferIsValid(vmbuffers[0]) {
            LockBuffer(vmbuffers[0], BUFFER_LOCK_EXCLUSIVE);
        }
        if BufferIsValid(vmbuffers[1]) {
            LockBuffer(vmbuffers[1], BUFFER_LOCK_EXCLUSIVE);
        }

        if clear_all_visible {
            unlock_vmbuffer = true;
        }
        if clear_all_visible_new {
            unlock_vmbuffer_new = true;
        }
    }

    /* NO EREPORT(ERROR) from here till changes are logged */
    START_CRIT_SECTION();

    /*
     * If this transaction commits, the old tuple will become DEAD sooner or
     * later.  Set flag that this page is a candidate for pruning once our xid
     * falls below the OldestXmin horizon.  If the transaction finally aborts,
     * the subsequent page pruning will be a no-op and the hint will be
     * cleared.
     *
     * We set the new page prunable as well. See heap_insert() for more on why
     * we do this when inserting tuples.
     */
    PageSetPrunable(page, xid);
    if newbuf != buffer {
        PageSetPrunable(newpage, xid);
    }

    if use_hot_update {
        /* Mark the old tuple as HOT-updated */
        HeapTupleSetHotUpdated(&raw const oldtup);
        /* And mark the new tuple as heap-only */
        HeapTupleSetHeapOnly(heaptup);
        /* Mark the caller's copy too, in case different from heaptup */
        HeapTupleSetHeapOnly(newtup);
    } else {
        /* Make sure tuples are correctly marked as not-HOT */
        HeapTupleClearHotUpdated(&raw const oldtup);
        HeapTupleClearHeapOnly(heaptup);
        HeapTupleClearHeapOnly(newtup);
    }

    RelationPutHeapTuple(relation, newbuf, heaptup, false); /* insert new tuple */

    /* Clear obsolete visibility flags, possibly set by ourselves above... */
    /* uint16 &= int: computed in int and truncated, as in the C */
    (*oldtup.t_data).t_infomask =
        ((*oldtup.t_data).t_infomask as c_int & !(HEAP_XMAX_BITS | HEAP_MOVED)) as uint16;
    (*oldtup.t_data).t_infomask2 =
        ((*oldtup.t_data).t_infomask2 as c_int & !HEAP_KEYS_UPDATED) as uint16;
    /* ... and store info about transaction updating this tuple */
    Assert!(TransactionIdIsValid(xmax_old_tuple));
    HeapTupleHeaderSetXmax(oldtup.t_data, xmax_old_tuple);
    (*oldtup.t_data).t_infomask |= infomask_old_tuple;
    (*oldtup.t_data).t_infomask2 |= infomask2_old_tuple;
    HeapTupleHeaderSetCmax(oldtup.t_data, cid, iscombo);

    /* record address of new tuple in t_ctid of old one */
    (*oldtup.t_data).t_ctid = (*heaptup).t_self;

    /*
     * Clear PD_ALL_VISIBLE flags and reset all visibilitymap bits. In all
     * cases, it's possible that PD_ALL_VISIBLE was set but the corresponding
     * visibility map bits were already clear.
     */
    if clear_all_visible {
        if visibilitymap_clear(relation, block, vmbuffer, VISIBILITYMAP_VALID_BITS as uint8) {
            /*
             * When old and new heap blocks' VM bits are on the same VM page,
             * that page is registered in the WAL record only once. If both
             * heap pages were PD_ALL_VISIBLE and either VM bit needs
             * clearing, we register the VM buffer as
             * HEAP_UPDATE_BLKREF_VM_NEW.
             */
            if clear_all_visible_new && vmbuffer == vmbuffer_new {
                vmbuffer_new_modified = true;
            } else {
                vmbuffer_modified = true;
            }
        }

        PageClearAllVisible(page);
    }
    if clear_all_visible_new {
        /*
         * If both heap blocks' VM bits are on the same VM buffer, this will
         * clear the new heap block's VM bits from the shared vmbuffer.
         */
        if visibilitymap_clear(
            relation,
            BufferGetBlockNumber(newbuf),
            vmbuffer_new,
            VISIBILITYMAP_VALID_BITS as uint8,
        ) {
            vmbuffer_new_modified = true;
        }

        PageClearAllVisible(newpage);
    }

    if newbuf != buffer {
        MarkBufferDirty(newbuf);
    }
    MarkBufferDirty(buffer);

    /* XLOG stuff */
    if RelationNeedsWAL(relation) {
        let recptr: XLogRecPtr;

        /*
         * For logical decoding we need combo CIDs to properly decode the
         * catalog.
         */
        if RelationIsAccessibleInLogicalDecoding(relation) {
            log_heap_new_cid(relation, &raw mut oldtup);
            log_heap_new_cid(relation, heaptup);
        }

        recptr = log_heap_update(
            relation,
            buffer,
            if vmbuffer_modified {
                vmbuffer
            } else {
                InvalidBuffer
            },
            newbuf,
            if vmbuffer_new_modified {
                vmbuffer_new
            } else {
                InvalidBuffer
            },
            &raw mut oldtup,
            heaptup,
            old_key_tuple,
            clear_all_visible,
            clear_all_visible_new,
            walLogical,
        );
        if newbuf != buffer {
            PageSetLSN(newpage, recptr);
        }
        PageSetLSN(page, recptr);

        if vmbuffer_modified {
            PageSetLSN(BufferGetPage(vmbuffer), recptr);
        }
        if vmbuffer_new_modified {
            PageSetLSN(BufferGetPage(vmbuffer_new), recptr);
        }
    }

    END_CRIT_SECTION();

    if unlock_vmbuffer {
        LockBuffer(vmbuffer, BUFFER_LOCK_UNLOCK);
    }
    if unlock_vmbuffer_new {
        LockBuffer(vmbuffer_new, BUFFER_LOCK_UNLOCK);
    }

    if newbuf != buffer {
        LockBuffer(newbuf, BUFFER_LOCK_UNLOCK);
    }
    LockBuffer(buffer, BUFFER_LOCK_UNLOCK);

    /*
     * Mark old tuple for invalidation from system caches at next command
     * boundary, and mark the new tuple for invalidation in case we abort. We
     * have to do this before releasing the buffer because oldtup is in the
     * buffer.  (heaptup is all in local memory, but it's necessary to process
     * both tuple versions in one call to inval.c so we can avoid redundant
     * sinval messages.)
     */
    CacheInvalidateHeapTuple(relation, &raw mut oldtup, heaptup);

    /* Now we can release the buffer(s) */
    if newbuf != buffer {
        ReleaseBuffer(newbuf);
    }
    ReleaseBuffer(buffer);
    if BufferIsValid(vmbuffer_new) {
        ReleaseBuffer(vmbuffer_new);
    }
    if BufferIsValid(vmbuffer) {
        ReleaseBuffer(vmbuffer);
    }

    /*
     * Release the lmgr tuple lock, if we had it.
     */
    if have_tuple_lock {
        UnlockTupleTuplock(relation, &raw const oldtup.t_self, *lockmode);
    }

    pgstat_count_heap_update(relation, use_hot_update, newbuf != buffer);

    /*
     * If heaptup is a private copy, release it.  Don't forget to copy t_self
     * back to the caller's image, too.
     */
    if heaptup != newtup {
        (*newtup).t_self = (*heaptup).t_self;
        heap_freetuple(heaptup);
    }

    /*
     * If it is a HOT update, the update may still need to update summarized
     * indexes, lest we fail to update those summaries and get incorrect
     * results (for example, minmax bounds of the block may change with this
     * update).
     */
    if use_hot_update {
        if summarized_update {
            *update_indexes = TU_Summarizing;
        } else {
            *update_indexes = TU_None;
        }
    } else {
        *update_indexes = TU_All;
    }

    if !old_key_tuple.is_null() && old_key_copied {
        heap_freetuple(old_key_tuple);
    }

    bms_free(hot_attrs);
    bms_free(sum_attrs);
    bms_free(key_attrs);
    bms_free(id_attrs);
    bms_free(modified_attrs);
    bms_free(interesting_attrs);

    TM_Ok
}

/* #ifdef USE_ASSERT_CHECKING */
/*
 * Confirm adequate lock held during heap_update(), per rules from
 * README.tuplock section "Locking to write inplace-updated tables".
 *
 * (Defined in every build, as the C is under USE_ASSERT_CHECKING: its only
 * caller calls it under "if ASSERT_CHECKING".)
 */
unsafe fn check_lock_if_inplace_updateable_rel(
    relation: Relation,
    otid: *const ItemPointerData,
    newtup: HeapTuple,
) {
    pg_func!(check_lock_if_inplace_updateable_rel);
    /* LOCKTAG_TUPLE acceptable for any catalog */
    match RelationGetRelid(relation) {
        r if r == RelationRelationId as Oid || r == DatabaseRelationId as Oid => {
            let mut tuptag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

            SET_LOCKTAG_TUPLE(
                tuptag.as_mut_ptr(),
                (*relation).rd_lockInfo.lockRelId.dbId,
                (*relation).rd_lockInfo.lockRelId.relId,
                ItemPointerGetBlockNumber(otid),
                ItemPointerGetOffsetNumber(otid),
            );
            if LockHeldByMe(tuptag.as_ptr(), InplaceUpdateTupleLock, false) {
                return;
            }
        }
        _ => {
            Assert!(!IsInplaceUpdateRelation(relation));
            return;
        }
    }

    match RelationGetRelid(relation) {
        r if r == RelationRelationId as Oid => {
            /* LOCKTAG_TUPLE or LOCKTAG_RELATION ok */
            let classForm: Form_pg_class = GETSTRUCT(newtup) as Form_pg_class;
            let relid: Oid = (*classForm).oid;
            let dbid: Oid;
            let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

            if IsSharedRelation(relid) {
                dbid = InvalidOid;
            } else {
                dbid = MyDatabaseId;
            }

            if (*classForm).relkind == RELKIND_INDEX as c_char {
                let irel: Relation = index_open(relid, AccessShareLock);

                SET_LOCKTAG_RELATION(tag.as_mut_ptr(), dbid, (*(*irel).rd_index).indrelid);
                index_close(irel, AccessShareLock);
            } else {
                SET_LOCKTAG_RELATION(tag.as_mut_ptr(), dbid, relid);
            }

            if !LockHeldByMe(tag.as_ptr(), ShareUpdateExclusiveLock, false)
                && !LockHeldByMe(tag.as_ptr(), ShareRowExclusiveLock, true)
            {
                elog!(
                    WARNING,
                    "missing lock for relation \"%s\" (OID %u, relkind %c) @ TID (%u,%u)",
                    NameStr(&raw const (*classForm).relname),
                    relid,
                    (*classForm).relkind as c_int,
                    ItemPointerGetBlockNumber(otid),
                    ItemPointerGetOffsetNumber(otid) as c_uint
                );
            }
        }
        r if r == DatabaseRelationId as Oid => {
            /* LOCKTAG_TUPLE required */
            let dbForm: Form_pg_database = GETSTRUCT(newtup) as Form_pg_database;

            elog!(
                WARNING,
                "missing lock on database \"%s\" (OID %u) @ TID (%u,%u)",
                NameStr(&raw const (*dbForm).datname),
                (*dbForm).oid,
                ItemPointerGetBlockNumber(otid),
                ItemPointerGetOffsetNumber(otid) as c_uint
            );
        }
        _ => {}
    }
}

/*
 * Confirm adequate relation lock held, per rules from README.tuplock section
 * "Locking to write inplace-updated tables".
 *
 * (Defined in every build, as the C is under USE_ASSERT_CHECKING: its only
 * caller calls it under "if ASSERT_CHECKING".)
 */
unsafe fn check_inplace_rel_lock(oldtup: HeapTuple) {
    pg_func!(check_inplace_rel_lock);
    let classForm: Form_pg_class = GETSTRUCT(oldtup) as Form_pg_class;
    let relid: Oid = (*classForm).oid;
    let dbid: Oid;
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    if IsSharedRelation(relid) {
        dbid = InvalidOid;
    } else {
        dbid = MyDatabaseId;
    }

    if (*classForm).relkind == RELKIND_INDEX as c_char {
        let irel: Relation = index_open(relid, AccessShareLock);

        SET_LOCKTAG_RELATION(tag.as_mut_ptr(), dbid, (*(*irel).rd_index).indrelid);
        index_close(irel, AccessShareLock);
    } else {
        SET_LOCKTAG_RELATION(tag.as_mut_ptr(), dbid, relid);
    }

    if !LockHeldByMe(tag.as_ptr(), ShareUpdateExclusiveLock, true) {
        elog!(
            WARNING,
            "missing lock for relation \"%s\" (OID %u, relkind %c) @ TID (%u,%u)",
            NameStr(&raw const (*classForm).relname),
            relid,
            (*classForm).relkind as c_int,
            ItemPointerGetBlockNumber(&raw const (*oldtup).t_self),
            ItemPointerGetOffsetNumber(&raw const (*oldtup).t_self) as c_uint
        );
    }
}
/* #endif */

/*
 * Check if the specified attribute's values are the same.  Subroutine for
 * HeapDetermineColumnsInfo.
 */
unsafe fn heap_attr_equals(
    tupdesc: TupleDesc,
    attrnum: c_int,
    value1: Datum,
    value2: Datum,
    isnull1: bool,
    isnull2: bool,
) -> bool {
    /*
     * If one value is NULL and other is not, then they are certainly not
     * equal
     */
    if isnull1 != isnull2 {
        return false;
    }

    /*
     * If both are NULL, they can be considered equal.
     */
    if isnull1 {
        return true;
    }

    /*
     * We do simple binary comparison of the two datums.  This may be overly
     * strict because there can be multiple binary representations for the
     * same logical value.  But we should be OK as long as there are no false
     * positives.  Using a type-specific equality operator is messy because
     * there could be multiple notions of equality in different operator
     * classes; furthermore, we cannot safely invoke user-defined functions
     * while holding exclusive buffer lock.
     */
    if attrnum <= 0 {
        /* The only allowed system columns are OIDs, so do this */
        DatumGetObjectId(value1) == DatumGetObjectId(value2)
    } else {
        let att: *mut CompactAttribute;

        Assert!(attrnum <= (*tupdesc).natts);
        att = TupleDescCompactAttr(tupdesc, attrnum.wrapping_sub(1));
        datumIsEqual(value1, value2, (*att).attbyval, (*att).attlen as c_int)
    }
}

/*
 * Check which columns are being updated.
 *
 * Given an updated tuple, determine (and return into the output bitmapset),
 * from those listed as interesting, the set of columns that changed.
 *
 * has_external indicates if any of the unmodified attributes (from those
 * listed as interesting) of the old tuple is a member of external_cols and is
 * stored externally.
 */
unsafe fn HeapDetermineColumnsInfo(
    relation: Relation,
    interesting_cols: *mut Bitmapset,
    external_cols: *mut Bitmapset,
    oldtup: HeapTuple,
    newtup: HeapTuple,
    has_external: *mut bool,
) -> *mut Bitmapset {
    let mut attidx: c_int;
    let mut modified: *mut Bitmapset = null_mut();
    let tupdesc: TupleDesc = RelationGetDescr(relation);

    attidx = -1;
    loop {
        attidx = bms_next_member(interesting_cols, attidx);
        if attidx < 0 {
            break;
        }
        /* attidx is zero-based, attrnum is the normal attribute number */
        /* int + int, converted to the int16 AttrNumber, as in the C */
        let attrnum: AttrNumber =
            attidx.wrapping_add(FirstLowInvalidHeapAttributeNumber) as AttrNumber;
        let value1: Datum;
        let value2: Datum;
        /* uninitialized in the C; set by heap_getattr */
        let mut isnull1: bool = false;
        /* uninitialized in the C; set by heap_getattr */
        let mut isnull2: bool = false;

        /*
         * If it's a whole-tuple reference, say "not equal".  It's not really
         * worth supporting this case, since it could only succeed after a
         * no-op update, which is hardly a case worth optimizing for.
         */
        if attrnum == 0 {
            modified = bms_add_member(modified, attidx);
            continue;
        }

        /*
         * Likewise, automatically say "not equal" for any system attribute
         * other than tableOID; we cannot expect these to be consistent in a
         * HOT chain, or even to be set correctly yet in the new tuple.
         */
        if attrnum < 0 {
            if attrnum as c_int != TableOidAttributeNumber {
                modified = bms_add_member(modified, attidx);
                continue;
            }
        }

        /*
         * Extract the corresponding values.  XXX this is pretty inefficient
         * if there are many indexed columns.  Should we do a single
         * heap_deform_tuple call on each tuple, instead?	But that doesn't
         * work for system columns ...
         */
        value1 = heap_getattr(oldtup, attrnum as c_int, tupdesc, &raw mut isnull1);
        value2 = heap_getattr(newtup, attrnum as c_int, tupdesc, &raw mut isnull2);

        if !heap_attr_equals(tupdesc, attrnum as c_int, value1, value2, isnull1, isnull2) {
            modified = bms_add_member(modified, attidx);
            continue;
        }

        /*
         * No need to check attributes that can't be stored externally. Note
         * that system attributes can't be stored externally.
         */
        if attrnum < 0
            || isnull1
            || (*TupleDescCompactAttr(tupdesc, (attrnum as c_int).wrapping_sub(1))).attlen as c_int
                != -1
        {
            continue;
        }

        /*
         * Check if the old tuple's attribute is stored externally and is a
         * member of external_cols.
         */
        if VARATT_IS_EXTERNAL(DatumGetPointer(value1) as *const varlena)
            && bms_is_member(attidx, external_cols)
        {
            *has_external = true;
        }
    }

    modified
}

/*
 *	simple_heap_update - replace a tuple
 *
 * This routine may be used to update a tuple when concurrent updates of
 * the target tuple are not expected (for example, because we have a lock
 * on the relation associated with the tuple).  Any failure is reported
 * via ereport().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn simple_heap_update(
    relation: Relation,
    otid: *const ItemPointerData,
    tup: HeapTuple,
    update_indexes: *mut TU_UpdateIndexes,
) {
    pg_func!(simple_heap_update);
    let result: TM_Result;
    /* filled in by heap_update on failure only */
    let mut tmfd: MaybeUninit<TM_FailureData> = MaybeUninit::uninit();
    /* set by heap_update */
    let mut lockmode: MaybeUninit<LockTupleMode> = MaybeUninit::uninit();

    result = heap_update(
        relation,
        otid,
        tup,
        GetCurrentCommandId(true),
        0,
        InvalidSnapshot,
        true, /* wait for commit */
        tmfd.as_mut_ptr(),
        lockmode.as_mut_ptr(),
        update_indexes,
    );
    match result {
        TM_SelfModified => {
            /* Tuple was already updated in current command? */
            elog!(ERROR, "tuple already updated by self");
        }

        TM_Ok => { /* done successfully */ }

        TM_Updated => {
            elog!(ERROR, "tuple concurrently updated");
        }

        TM_Deleted => {
            elog!(ERROR, "tuple concurrently deleted");
        }

        _ => {
            elog!(ERROR, "unrecognized heap_update status: %u", result);
        }
    }
}

/*
 * Return the MultiXactStatus corresponding to the given tuple lock mode.
 */
unsafe fn get_mxact_status_for_lock(mode: LockTupleMode, is_update: bool) -> MultiXactStatus {
    pg_func!(get_mxact_status_for_lock);
    let retval: c_int;

    /* tupleLockExtraInfo[mode]: no bounds check, as in the C */
    if is_update {
        retval = (*tupleLockExtraInfo.as_ptr().wrapping_add(mode as usize)).updstatus;
    } else {
        retval = (*tupleLockExtraInfo.as_ptr().wrapping_add(mode as usize)).lockstatus;
    }

    if retval == -1 {
        elog!(
            ERROR,
            "invalid lock tuple mode %d/%s",
            mode as c_int,
            if is_update {
                c"true".as_ptr()
            } else {
                c"false".as_ptr()
            }
        );
    }

    retval as MultiXactStatus
}

/*
 *	heap_lock_tuple - lock a tuple in shared or exclusive mode
 *
 * Note that this acquires a buffer pin, which the caller must release.
 *
 * Input parameters:
 *	relation: relation containing tuple (caller must hold suitable lock)
 *	cid: current command ID (used for visibility test, and stored into
 *		tuple's cmax if lock is successful)
 *	mode: indicates if shared or exclusive tuple lock is desired
 *	wait_policy: what to do if tuple lock is not available
 *	follow_updates: if true, follow the update chain to also lock descendant
 *		tuples.
 *
 * Output parameters:
 *	*tuple: all fields filled in
 *	*buffer: set to buffer holding tuple (pinned but not locked at exit)
 *	*tmfd: filled in failure cases (see below)
 *
 * Function results are the same as the ones for table_tuple_lock().
 *
 * In the failure cases other than TM_Invisible, the routine fills
 * *tmfd with the tuple's t_ctid, t_xmax (resolving a possible MultiXact,
 * if necessary), and t_cmax (the last only for TM_SelfModified,
 * since we cannot obtain cmax from a combo CID generated by another
 * transaction).
 * See comments for struct TM_FailureData for additional info.
 *
 * See README.tuplock for a thorough explanation of this mechanism.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_lock_tuple(
    relation: Relation,
    tuple: HeapTuple,
    cid: CommandId,
    mode: LockTupleMode,
    wait_policy: LockWaitPolicy,
    follow_updates: bool,
    buffer: *mut Buffer,
    tmfd: *mut TM_FailureData,
) -> TM_Result {
    pg_func!(heap_lock_tuple);
    let mut result: TM_Result;
    let tid: ItemPointer = &raw mut (*tuple).t_self;
    let lp: ItemId;
    let page: Page;
    let mut vmbuffer: Buffer = InvalidBuffer;
    let mut unlock_vmbuffer: bool = false;
    let block: BlockNumber;
    /* uninitialized in the C; set by compute_new_xmax_infomask */
    let mut xid: TransactionId = 0;
    let xmax: TransactionId;
    let old_infomask: uint16;
    /* uninitialized in the C; set by compute_new_xmax_infomask */
    let mut new_infomask: uint16 = 0;
    /* uninitialized in the C; set by compute_new_xmax_infomask */
    let mut new_infomask2: uint16 = 0;
    let mut first_time: bool = true;
    let mut skip_tuple_lock: bool = false;
    let mut have_tuple_lock: bool = false;
    let mut cleared_all_frozen: bool = false;

    *buffer = ReadBuffer(relation, ItemPointerGetBlockNumber(tid));
    block = ItemPointerGetBlockNumber(tid);
    page = BufferGetPage(*buffer);

    /*
     * Before locking the buffer, pin the visibility map page if it appears to
     * be necessary.  Since we haven't got the lock yet, someone else might be
     * in the middle of changing this, so we'll need to recheck after we have
     * the lock.
     */
    if PageIsAllVisible(page) {
        visibilitymap_pin(relation, block, &raw mut vmbuffer);
    }

    LockBuffer(*buffer, BUFFER_LOCK_EXCLUSIVE);

    lp = PageGetItemId(page, ItemPointerGetOffsetNumber(tid));
    Assert!(ItemIdIsNormal(lp));

    (*tuple).t_data = PageGetItem(page, lp) as HeapTupleHeader;
    (*tuple).t_len = ItemIdGetLength(lp) as uint32;
    (*tuple).t_tableOid = RelationGetRelid(relation);

    /*
     * The C's labels: "goto l3" is "continue 'l3", "goto failed" is
     * "break 'failed", "goto out_locked" is "break 'out_locked" and
     * "goto out_unlocked" is "break 'out_unlocked".
     */
    'out_unlocked: {
        'out_locked: {
            /* l3: */
            'l3: loop {
                result = HeapTupleSatisfiesUpdate(tuple, cid, *buffer);

                'failed: {
                    if result == TM_Invisible {
                        /*
                         * This is possible, but only when locking a tuple for ON CONFLICT DO
                         * SELECT/UPDATE.  We return this value here rather than throwing an
                         * error in order to give that case the opportunity to throw a more
                         * specific error.
                         */
                        result = TM_Invisible;
                        break 'out_locked;
                    } else if result == TM_BeingModified
                        || result == TM_Updated
                        || result == TM_Deleted
                    {
                        let xwait: TransactionId;
                        let infomask: uint16;
                        let infomask2: uint16;
                        let mut require_sleep: bool;
                        /* uninitialized in the C; set by ItemPointerCopy */
                        let mut t_ctid: ItemPointerData = zeroed();

                        /* must copy state data before unlocking buffer */
                        xwait = HeapTupleHeaderGetRawXmax((*tuple).t_data);
                        infomask = (*(*tuple).t_data).t_infomask;
                        infomask2 = (*(*tuple).t_data).t_infomask2;
                        ItemPointerCopy(&raw const (*(*tuple).t_data).t_ctid, &raw mut t_ctid);

                        LockBuffer(*buffer, BUFFER_LOCK_UNLOCK);

                        /*
                         * If any subtransaction of the current top transaction already holds
                         * a lock as strong as or stronger than what we're requesting, we
                         * effectively hold the desired lock already.  We *must* succeed
                         * without trying to take the tuple lock, else we will deadlock
                         * against anyone wanting to acquire a stronger lock.
                         *
                         * Note we only do this the first time we loop on the HTSU result;
                         * there is no point in testing in subsequent passes, because
                         * evidently our own transaction cannot have acquired a new lock after
                         * the first time we checked.
                         */
                        if first_time {
                            first_time = false;

                            if (infomask as c_int & HEAP_XMAX_IS_MULTI) != 0 {
                                let mut i: c_int;
                                let nmembers: c_int;
                                /* uninitialized in the C; set by GetMultiXactIdMembers */
                                let mut members: *mut MultiXactMember = null_mut();

                                /*
                                 * We don't need to allow old multixacts here; if that had
                                 * been the case, HeapTupleSatisfiesUpdate would have returned
                                 * MayBeUpdated and we wouldn't be here.
                                 */
                                nmembers = GetMultiXactIdMembers(
                                    xwait,
                                    &raw mut members,
                                    false,
                                    HEAP_XMAX_IS_LOCKED_ONLY(infomask),
                                );

                                i = 0;
                                while i < nmembers {
                                    /* only consider members of our own transaction */
                                    if !TransactionIdIsCurrentTransactionId(
                                        (*members.add(i as usize)).xid,
                                    ) {
                                        i += 1;
                                        continue;
                                    }

                                    /* int >= LockTupleMode (unsigned): compared as unsigned, as in the C */
                                    if TUPLOCK_from_mxstatus((*members.add(i as usize)).status)
                                        as LockTupleMode
                                        >= mode
                                    {
                                        pfree(members as *mut c_void);
                                        result = TM_Ok;
                                        break 'out_unlocked;
                                    } else {
                                        /*
                                         * Disable acquisition of the heavyweight tuple lock.
                                         * Otherwise, when promoting a weaker lock, we might
                                         * deadlock with another locker that has acquired the
                                         * heavyweight tuple lock and is waiting for our
                                         * transaction to finish.
                                         *
                                         * Note that in this case we still need to wait for
                                         * the multixact if required, to avoid acquiring
                                         * conflicting locks.
                                         */
                                        skip_tuple_lock = true;
                                    }
                                    i += 1;
                                }

                                if !members.is_null() {
                                    pfree(members as *mut c_void);
                                }
                            } else if TransactionIdIsCurrentTransactionId(xwait) {
                                match mode {
                                    LockTupleKeyShare => {
                                        Assert!(
                                            HEAP_XMAX_IS_KEYSHR_LOCKED(infomask)
                                                || HEAP_XMAX_IS_SHR_LOCKED(infomask)
                                                || HEAP_XMAX_IS_EXCL_LOCKED(infomask)
                                        );
                                        result = TM_Ok;
                                        break 'out_unlocked;
                                    }
                                    LockTupleShare => {
                                        if HEAP_XMAX_IS_SHR_LOCKED(infomask)
                                            || HEAP_XMAX_IS_EXCL_LOCKED(infomask)
                                        {
                                            result = TM_Ok;
                                            break 'out_unlocked;
                                        }
                                    }
                                    LockTupleNoKeyExclusive => {
                                        if HEAP_XMAX_IS_EXCL_LOCKED(infomask) {
                                            result = TM_Ok;
                                            break 'out_unlocked;
                                        }
                                    }
                                    LockTupleExclusive => {
                                        if HEAP_XMAX_IS_EXCL_LOCKED(infomask)
                                            && (infomask2 as c_int & HEAP_KEYS_UPDATED) != 0
                                        {
                                            result = TM_Ok;
                                            break 'out_unlocked;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }

                        /*
                         * Initially assume that we will have to wait for the locking
                         * transaction(s) to finish.  We check various cases below in which
                         * this can be turned off.
                         */
                        require_sleep = true;
                        if mode == LockTupleKeyShare {
                            /*
                             * If we're requesting KeyShare, and there's no update present, we
                             * don't need to wait.  Even if there is an update, we can still
                             * continue if the key hasn't been modified.
                             *
                             * However, if there are updates, we need to walk the update chain
                             * to mark future versions of the row as locked, too.  That way,
                             * if somebody deletes that future version, we're protected
                             * against the key going away.  This locking of future versions
                             * could block momentarily, if a concurrent transaction is
                             * deleting a key; or it could return a value to the effect that
                             * the transaction deleting the key has already committed.  So we
                             * do this before re-locking the buffer; otherwise this would be
                             * prone to deadlocks.
                             *
                             * Note that the TID we're locking was grabbed before we unlocked
                             * the buffer.  For it to change while we're not looking, the
                             * other properties we're testing for below after re-locking the
                             * buffer would also change, in which case we would restart this
                             * loop above.
                             */
                            if (infomask2 as c_int & HEAP_KEYS_UPDATED) == 0 {
                                let updated: bool;

                                updated = !HEAP_XMAX_IS_LOCKED_ONLY(infomask);

                                /*
                                 * If there are updates, follow the update chain; bail out if
                                 * that cannot be done.
                                 */
                                if follow_updates
                                    && updated
                                    && !ItemPointerEquals(
                                        &raw const (*tuple).t_self,
                                        &raw const t_ctid,
                                    )
                                {
                                    let res: TM_Result;

                                    res = heap_lock_updated_tuple(
                                        relation,
                                        infomask,
                                        xwait,
                                        &raw const t_ctid,
                                        GetCurrentTransactionId(),
                                        mode,
                                    );
                                    if res != TM_Ok {
                                        result = res;
                                        /* recovery code expects to have buffer lock held */
                                        LockBuffer(*buffer, BUFFER_LOCK_EXCLUSIVE);
                                        break 'failed;
                                    }
                                }

                                LockBuffer(*buffer, BUFFER_LOCK_EXCLUSIVE);

                                /*
                                 * Make sure it's still an appropriate lock, else start over.
                                 * Also, if it wasn't updated before we released the lock, but
                                 * is updated now, we start over too; the reason is that we
                                 * now need to follow the update chain to lock the new
                                 * versions.
                                 */
                                if !HeapTupleHeaderIsOnlyLocked((*tuple).t_data)
                                    && (((*(*tuple).t_data).t_infomask2 as c_int
                                        & HEAP_KEYS_UPDATED)
                                        != 0
                                        || !updated)
                                {
                                    continue 'l3;
                                }

                                /* Things look okay, so we can skip sleeping */
                                require_sleep = false;

                                /*
                                 * Note we allow Xmax to change here; other updaters/lockers
                                 * could have modified it before we grabbed the buffer lock.
                                 * However, this is not a problem, because with the recheck we
                                 * just did we ensure that they still don't conflict with the
                                 * lock we want.
                                 */
                            }
                        } else if mode == LockTupleShare {
                            /*
                             * If we're requesting Share, we can similarly avoid sleeping if
                             * there's no update and no exclusive lock present.
                             */
                            if HEAP_XMAX_IS_LOCKED_ONLY(infomask)
                                && !HEAP_XMAX_IS_EXCL_LOCKED(infomask)
                            {
                                LockBuffer(*buffer, BUFFER_LOCK_EXCLUSIVE);

                                /*
                                 * Make sure it's still an appropriate lock, else start over.
                                 * See above about allowing xmax to change.
                                 */
                                if !HEAP_XMAX_IS_LOCKED_ONLY((*(*tuple).t_data).t_infomask)
                                    || HEAP_XMAX_IS_EXCL_LOCKED((*(*tuple).t_data).t_infomask)
                                {
                                    continue 'l3;
                                }
                                require_sleep = false;
                            }
                        } else if mode == LockTupleNoKeyExclusive {
                            /*
                             * If we're requesting NoKeyExclusive, we might also be able to
                             * avoid sleeping; just ensure that there no conflicting lock
                             * already acquired.
                             */
                            if (infomask as c_int & HEAP_XMAX_IS_MULTI) != 0 {
                                if !DoesMultiXactIdConflict(
                                    xwait as MultiXactId,
                                    infomask,
                                    mode,
                                    null_mut(),
                                ) {
                                    /*
                                     * No conflict, but if the xmax changed under us in the
                                     * meantime, start over.
                                     */
                                    LockBuffer(*buffer, BUFFER_LOCK_EXCLUSIVE);
                                    if xmax_infomask_changed(
                                        (*(*tuple).t_data).t_infomask,
                                        infomask,
                                    ) || !TransactionIdEquals(
                                        HeapTupleHeaderGetRawXmax((*tuple).t_data),
                                        xwait,
                                    ) {
                                        continue 'l3;
                                    }

                                    /* otherwise, we're good */
                                    require_sleep = false;
                                }
                            } else if HEAP_XMAX_IS_KEYSHR_LOCKED(infomask) {
                                LockBuffer(*buffer, BUFFER_LOCK_EXCLUSIVE);

                                /* if the xmax changed in the meantime, start over */
                                if xmax_infomask_changed((*(*tuple).t_data).t_infomask, infomask)
                                    || !TransactionIdEquals(
                                        HeapTupleHeaderGetRawXmax((*tuple).t_data),
                                        xwait,
                                    )
                                {
                                    continue 'l3;
                                }
                                /* otherwise, we're good */
                                require_sleep = false;
                            }
                        }

                        /*
                         * As a check independent from those above, we can also avoid sleeping
                         * if the current transaction is the sole locker of the tuple.  Note
                         * that the strength of the lock already held is irrelevant; this is
                         * not about recording the lock in Xmax (which will be done regardless
                         * of this optimization, below).  Also, note that the cases where we
                         * hold a lock stronger than we are requesting are already handled
                         * above by not doing anything.
                         *
                         * Note we only deal with the non-multixact case here; MultiXactIdWait
                         * is well equipped to deal with this situation on its own.
                         */
                        if require_sleep
                            && (infomask as c_int & HEAP_XMAX_IS_MULTI) == 0
                            && TransactionIdIsCurrentTransactionId(xwait)
                        {
                            /* ... but if the xmax changed in the meantime, start over */
                            LockBuffer(*buffer, BUFFER_LOCK_EXCLUSIVE);
                            if xmax_infomask_changed((*(*tuple).t_data).t_infomask, infomask)
                                || !TransactionIdEquals(
                                    HeapTupleHeaderGetRawXmax((*tuple).t_data),
                                    xwait,
                                )
                            {
                                continue 'l3;
                            }
                            Assert!(HEAP_XMAX_IS_LOCKED_ONLY((*(*tuple).t_data).t_infomask));
                            require_sleep = false;
                        }

                        /*
                         * Time to sleep on the other transaction/multixact, if necessary.
                         *
                         * If the other transaction is an update/delete that's already
                         * committed, then sleeping cannot possibly do any good: if we're
                         * required to sleep, get out to raise an error instead.
                         *
                         * By here, we either have already acquired the buffer exclusive lock,
                         * or we must wait for the locking transaction or multixact; so below
                         * we ensure that we grab buffer lock after the sleep.
                         */
                        if require_sleep && (result == TM_Updated || result == TM_Deleted) {
                            LockBuffer(*buffer, BUFFER_LOCK_EXCLUSIVE);
                            break 'failed;
                        } else if require_sleep {
                            /*
                             * Acquire tuple lock to establish our priority for the tuple, or
                             * die trying.  LockTuple will release us when we are next-in-line
                             * for the tuple.  We must do this even if we are share-locking,
                             * but not if we already have a weaker lock on the tuple.
                             *
                             * If we are forced to "start over" below, we keep the tuple lock;
                             * this arranges that we stay at the head of the line while
                             * rechecking tuple state.
                             */
                            if !skip_tuple_lock
                                && !heap_acquire_tuplock(
                                    relation,
                                    tid,
                                    mode,
                                    wait_policy,
                                    &raw mut have_tuple_lock,
                                )
                            {
                                /*
                                 * This can only happen if wait_policy is Skip and the lock
                                 * couldn't be obtained.
                                 */
                                result = TM_WouldBlock;
                                /* recovery code expects to have buffer lock held */
                                LockBuffer(*buffer, BUFFER_LOCK_EXCLUSIVE);
                                break 'failed;
                            }

                            if (infomask as c_int & HEAP_XMAX_IS_MULTI) != 0 {
                                let status: MultiXactStatus =
                                    get_mxact_status_for_lock(mode, false);

                                /* We only ever lock tuples, never update them */
                                if status >= MultiXactStatusNoKeyUpdate {
                                    elog!(ERROR, "invalid lock mode in heap_lock_tuple");
                                }

                                /* wait for multixact to end, or die trying  */
                                match wait_policy {
                                    LockWaitBlock => {
                                        MultiXactIdWait(
                                            xwait as MultiXactId,
                                            status,
                                            infomask,
                                            relation,
                                            &raw const (*tuple).t_self,
                                            XLTW_Lock,
                                            null_mut(),
                                        );
                                    }
                                    LockWaitSkip => {
                                        if !ConditionalMultiXactIdWait(
                                            xwait as MultiXactId,
                                            status,
                                            infomask,
                                            relation,
                                            null_mut(),
                                            false,
                                        ) {
                                            result = TM_WouldBlock;
                                            /* recovery code expects to have buffer lock held */
                                            LockBuffer(*buffer, BUFFER_LOCK_EXCLUSIVE);
                                            break 'failed;
                                        }
                                    }
                                    LockWaitError => {
                                        if !ConditionalMultiXactIdWait(
                                            xwait as MultiXactId,
                                            status,
                                            infomask,
                                            relation,
                                            null_mut(),
                                            log_lock_failures,
                                        ) {
                                            ereport!(
                                                ERROR,
                                                errcode(ERRCODE_LOCK_NOT_AVAILABLE),
                                                errmsg!(
                                                    "could not obtain lock on row in relation \"%s\"",
                                                    RelationGetRelationName(relation)
                                                )
                                            );
                                        }
                                    }
                                    _ => {}
                                }

                                /*
                                 * Of course, the multixact might not be done here: if we're
                                 * requesting a light lock mode, other transactions with light
                                 * locks could still be alive, as well as locks owned by our
                                 * own xact or other subxacts of this backend.  We need to
                                 * preserve the surviving MultiXact members.  Note that it
                                 * isn't absolutely necessary in the latter case, but doing so
                                 * is simpler.
                                 */
                            } else {
                                /* wait for regular transaction to end, or die trying */
                                match wait_policy {
                                    LockWaitBlock => {
                                        XactLockTableWait(
                                            xwait,
                                            relation,
                                            &raw const (*tuple).t_self,
                                            XLTW_Lock,
                                        );
                                    }
                                    LockWaitSkip => {
                                        if !ConditionalXactLockTableWait(xwait, false) {
                                            result = TM_WouldBlock;
                                            /* recovery code expects to have buffer lock held */
                                            LockBuffer(*buffer, BUFFER_LOCK_EXCLUSIVE);
                                            break 'failed;
                                        }
                                    }
                                    LockWaitError => {
                                        if !ConditionalXactLockTableWait(xwait, log_lock_failures) {
                                            ereport!(
                                                ERROR,
                                                errcode(ERRCODE_LOCK_NOT_AVAILABLE),
                                                errmsg!(
                                                    "could not obtain lock on row in relation \"%s\"",
                                                    RelationGetRelationName(relation)
                                                )
                                            );
                                        }
                                    }
                                    _ => {}
                                }
                            }

                            /* if there are updates, follow the update chain */
                            if follow_updates
                                && !HEAP_XMAX_IS_LOCKED_ONLY(infomask)
                                && !ItemPointerEquals(&raw const (*tuple).t_self, &raw const t_ctid)
                            {
                                let res: TM_Result;

                                res = heap_lock_updated_tuple(
                                    relation,
                                    infomask,
                                    xwait,
                                    &raw const t_ctid,
                                    GetCurrentTransactionId(),
                                    mode,
                                );
                                if res != TM_Ok {
                                    result = res;
                                    /* recovery code expects to have buffer lock held */
                                    LockBuffer(*buffer, BUFFER_LOCK_EXCLUSIVE);
                                    break 'failed;
                                }
                            }

                            LockBuffer(*buffer, BUFFER_LOCK_EXCLUSIVE);

                            /*
                             * xwait is done, but if xwait had just locked the tuple then some
                             * other xact could update this tuple before we get to this point.
                             * Check for xmax change, and start over if so.
                             */
                            if xmax_infomask_changed((*(*tuple).t_data).t_infomask, infomask)
                                || !TransactionIdEquals(
                                    HeapTupleHeaderGetRawXmax((*tuple).t_data),
                                    xwait,
                                )
                            {
                                continue 'l3;
                            }

                            if (infomask as c_int & HEAP_XMAX_IS_MULTI) == 0 {
                                /*
                                 * Otherwise check if it committed or aborted.  Note we cannot
                                 * be here if the tuple was only locked by somebody who didn't
                                 * conflict with us; that would have been handled above.  So
                                 * that transaction must necessarily be gone by now.  But
                                 * don't check for this in the multixact case, because some
                                 * locker transactions might still be running.
                                 */
                                UpdateXmaxHintBits((*tuple).t_data, *buffer, xwait);
                            }
                        }

                        /* By here, we're certain that we hold buffer exclusive lock again */

                        /*
                         * We may lock if previous xmax aborted, or if it committed but only
                         * locked the tuple without updating it; or if we didn't have to wait
                         * at all for whatever reason.
                         */
                        if !require_sleep
                            || ((*(*tuple).t_data).t_infomask as c_int & HEAP_XMAX_INVALID) != 0
                            || HEAP_XMAX_IS_LOCKED_ONLY((*(*tuple).t_data).t_infomask)
                            || HeapTupleHeaderIsOnlyLocked((*tuple).t_data)
                        {
                            result = TM_Ok;
                        } else if !ItemPointerEquals(
                            &raw const (*tuple).t_self,
                            &raw const (*(*tuple).t_data).t_ctid,
                        ) {
                            result = TM_Updated;
                        } else {
                            result = TM_Deleted;
                        }
                    }
                }

                /* failed: */
                if result != TM_Ok {
                    Assert!(
                        result == TM_SelfModified
                            || result == TM_Updated
                            || result == TM_Deleted
                            || result == TM_WouldBlock
                    );

                    /*
                     * When locking a tuple under LockWaitSkip semantics and we fail with
                     * TM_WouldBlock above, it's possible for concurrent transactions to
                     * release the lock and set HEAP_XMAX_INVALID in the meantime.  So
                     * this assert is slightly different from the equivalent one in
                     * heap_delete and heap_update.
                     */
                    Assert!(
                        (result == TM_WouldBlock)
                            || ((*(*tuple).t_data).t_infomask as c_int & HEAP_XMAX_INVALID) == 0
                    );
                    Assert!(
                        result != TM_Updated
                            || !ItemPointerEquals(
                                &raw const (*tuple).t_self,
                                &raw const (*(*tuple).t_data).t_ctid
                            )
                    );
                    (*tmfd).ctid = (*(*tuple).t_data).t_ctid;
                    (*tmfd).xmax = HeapTupleHeaderGetUpdateXid((*tuple).t_data);
                    if result == TM_SelfModified {
                        (*tmfd).cmax = HeapTupleHeaderGetCmax((*tuple).t_data);
                    } else {
                        (*tmfd).cmax = InvalidCommandId;
                    }
                    break 'out_locked;
                }

                /*
                 * If we didn't pin the visibility map page and the page has become all
                 * visible while we were busy locking the buffer, or during some
                 * subsequent window during which we had it unlocked, we'll have to unlock
                 * and re-lock, to avoid holding the buffer lock across I/O.  That's a bit
                 * unfortunate, especially since we'll now have to recheck whether the
                 * tuple has been locked or updated under us, but hopefully it won't
                 * happen very often.
                 */
                if vmbuffer == InvalidBuffer && PageIsAllVisible(page) {
                    LockBuffer(*buffer, BUFFER_LOCK_UNLOCK);
                    visibilitymap_pin(relation, block, &raw mut vmbuffer);
                    LockBuffer(*buffer, BUFFER_LOCK_EXCLUSIVE);
                    continue 'l3;
                }
                break;
            }

            xmax = HeapTupleHeaderGetRawXmax((*tuple).t_data);
            old_infomask = (*(*tuple).t_data).t_infomask;

            /*
             * If this is the first possibly-multixact-able operation in the current
             * transaction, set my per-backend OldestMemberMXactId setting. We can be
             * certain that the transaction will never become a member of any older
             * MultiXactIds than that.  (We have to do this even if we end up just
             * using our own TransactionId below, since some other backend could
             * incorporate our XID into a MultiXact immediately afterwards.)
             */
            MultiXactIdSetOldestMember();

            /*
             * Compute the new xmax and infomask to store into the tuple.  Note we do
             * not modify the tuple just yet, because that would leave it in the wrong
             * state if multixact.c elogs.
             */
            compute_new_xmax_infomask(
                xmax,
                old_infomask,
                (*(*tuple).t_data).t_infomask2,
                GetCurrentTransactionId(),
                mode,
                false,
                &raw mut xid,
                &raw mut new_infomask,
                &raw mut new_infomask2,
            );

            /* Lock VM buffer before entering critical section */
            if PageIsAllVisible(page) {
                LockBuffer(vmbuffer, BUFFER_LOCK_EXCLUSIVE);
                unlock_vmbuffer = true;
            }

            START_CRIT_SECTION();

            /*
             * Store transaction information of xact locking the tuple.
             *
             * Note: Cmax is meaningless in this context, so don't set it; this avoids
             * possibly generating a useless combo CID.  Moreover, if we're locking a
             * previously updated tuple, it's important to preserve the Cmax.
             *
             * Also reset the HOT UPDATE bit, but only if there's no update; otherwise
             * we would break the HOT chain.
             */
            /* uint16 &= int: computed in int and truncated, as in the C */
            (*(*tuple).t_data).t_infomask =
                ((*(*tuple).t_data).t_infomask as c_int & !HEAP_XMAX_BITS) as uint16;
            (*(*tuple).t_data).t_infomask2 =
                ((*(*tuple).t_data).t_infomask2 as c_int & !HEAP_KEYS_UPDATED) as uint16;
            (*(*tuple).t_data).t_infomask |= new_infomask;
            (*(*tuple).t_data).t_infomask2 |= new_infomask2;
            if HEAP_XMAX_IS_LOCKED_ONLY(new_infomask) {
                HeapTupleHeaderClearHotUpdated((*tuple).t_data);
            }
            HeapTupleHeaderSetXmax((*tuple).t_data, xid);

            /*
             * Make sure there is no forward chain link in t_ctid.  Note that in the
             * cases where the tuple has been updated, we must not overwrite t_ctid,
             * because it was set by the updater.  Moreover, if the tuple has been
             * updated, we need to follow the update chain to lock the new versions of
             * the tuple as well.
             */
            if HEAP_XMAX_IS_LOCKED_ONLY(new_infomask) {
                (*(*tuple).t_data).t_ctid = *tid;
            }

            /* Clear only the all-frozen bit on visibility map if needed */
            if PageIsAllVisible(page) {
                if visibilitymap_clear(relation, block, vmbuffer, VISIBILITYMAP_ALL_FROZEN as uint8)
                {
                    cleared_all_frozen = true;
                }
            }

            MarkBufferDirty(*buffer);

            /*
             * XLOG stuff.  You might think that we don't need an XLOG record because
             * there is no state change worth restoring after a crash.  You would be
             * wrong however: we have just written either a TransactionId or a
             * MultiXactId that may never have been seen on disk before, and we need
             * to make sure that there are XLOG entries covering those ID numbers.
             * Else the same IDs might be re-used after a crash, which would be
             * disastrous if this page made it to disk before the crash.  Essentially
             * we have to enforce the WAL log-before-data rule even in this case.
             * (Also, in a PITR log-shipping or 2PC environment, we have to have XLOG
             * entries for everything anyway.)
             */
            if RelationNeedsWAL(relation) {
                /* uninitialized in the C; its 8 bytes are all assigned below */
                let mut xlrec: xl_heap_lock = zeroed();
                let recptr: XLogRecPtr;

                XLogBeginInsert();
                XLogRegisterBuffer(
                    HEAP_LOCK_BLKREF_HEAP as uint8,
                    *buffer,
                    REGBUF_STANDARD as uint8,
                );

                xlrec.offnum = ItemPointerGetOffsetNumber(&raw const (*tuple).t_self);
                xlrec.xmax = xid;
                xlrec.infobits_set = compute_infobits(new_infomask, (*(*tuple).t_data).t_infomask2);
                xlrec.flags = (if cleared_all_frozen {
                    XLH_LOCK_ALL_FROZEN_CLEARED
                } else {
                    0
                }) as uint8;
                XLogRegisterData(&raw const xlrec as *const c_void, SizeOfHeapLock as uint32);

                if cleared_all_frozen {
                    XLogRegisterBuffer(HEAP_LOCK_BLKREF_VM as uint8, vmbuffer, 0);
                }

                /* we don't decode row locks atm, so no need to log the origin */

                recptr = XLogInsert(RM_HEAP_ID as RmgrId, XLOG_HEAP_LOCK as uint8);

                PageSetLSN(page, recptr);

                if cleared_all_frozen {
                    PageSetLSN(BufferGetPage(vmbuffer), recptr);
                }
            }

            END_CRIT_SECTION();

            /* release VM lock first, since it covers many heap blocks */
            if unlock_vmbuffer {
                LockBuffer(vmbuffer, BUFFER_LOCK_UNLOCK);
                unlock_vmbuffer = false;
            }

            result = TM_Ok;
        }

        /* out_locked: */
        LockBuffer(*buffer, BUFFER_LOCK_UNLOCK);
        Assert!(!unlock_vmbuffer);
    }

    /* out_unlocked: */
    if BufferIsValid(vmbuffer) {
        ReleaseBuffer(vmbuffer);
    }

    /*
     * Don't update the visibility map here. Locking a tuple doesn't change
     * visibility info.
     */

    /*
     * Now that we have successfully marked the tuple as locked, we can
     * release the lmgr tuple lock, if we had it.
     */
    if have_tuple_lock {
        UnlockTupleTuplock(relation, tid, mode);
    }

    result
}

/*
 * Acquire heavyweight lock on the given tuple, in preparation for acquiring
 * its normal, Xmax-based tuple lock.
 *
 * have_tuple_lock is an input and output parameter: on input, it indicates
 * whether the lock has previously been acquired (and this function does
 * nothing in that case).  If this function returns success, have_tuple_lock
 * has been flipped to true.
 *
 * Returns false if it was unable to obtain the lock; this can only happen if
 * wait_policy is Skip.
 */
unsafe fn heap_acquire_tuplock(
    relation: Relation,
    tid: *const ItemPointerData,
    mode: LockTupleMode,
    wait_policy: LockWaitPolicy,
    have_tuple_lock: *mut bool,
) -> bool {
    pg_func!(heap_acquire_tuplock);
    if *have_tuple_lock {
        return true;
    }

    match wait_policy {
        LockWaitBlock => {
            LockTupleTuplock(relation, tid, mode);
        }

        LockWaitSkip => {
            if !ConditionalLockTupleTuplock(relation, tid, mode, false) {
                return false;
            }
        }

        LockWaitError => {
            if !ConditionalLockTupleTuplock(relation, tid, mode, log_lock_failures) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_LOCK_NOT_AVAILABLE),
                    errmsg!(
                        "could not obtain lock on row in relation \"%s\"",
                        RelationGetRelationName(relation)
                    )
                );
            }
        }
        _ => {}
    }
    *have_tuple_lock = true;

    true
}

/*
 * Given an original set of Xmax and infomask, and a transaction (identified by
 * add_to_xmax) acquiring a new lock of some mode, compute the new Xmax and
 * corresponding infomasks to use on the tuple.
 *
 * Note that this might have side effects such as creating a new MultiXactId.
 *
 * Most callers will have called HeapTupleSatisfiesUpdate before this function;
 * that will have set the HEAP_XMAX_INVALID bit if the xmax was a MultiXactId
 * but it was not running anymore. There is a race condition, which is that the
 * MultiXactId may have finished since then, but that uncommon case is handled
 * either here, or within MultiXactIdExpand.
 *
 * There is a similar race condition possible when the old xmax was a regular
 * TransactionId.  We test TransactionIdIsInProgress again just to narrow the
 * window, but it's still possible to end up creating an unnecessary
 * MultiXactId.  Fortunately this is harmless.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn compute_new_xmax_infomask(
    xmax: TransactionId,
    mut old_infomask: uint16,
    old_infomask2: uint16,
    add_to_xmax: TransactionId,
    mut mode: LockTupleMode,
    is_update: bool,
    result_xmax: *mut TransactionId,
    result_infomask: *mut uint16,
    result_infomask2: *mut uint16,
) {
    pg_func!(compute_new_xmax_infomask);
    let new_xmax: TransactionId;
    let mut new_infomask: uint16;
    let mut new_infomask2: uint16;

    Assert!(TransactionIdIsCurrentTransactionId(add_to_xmax));

    /* l5: (each "goto l5" below is a "continue 'l5") */
    'l5: loop {
        new_infomask = 0;
        new_infomask2 = 0;
        if (old_infomask as c_int & HEAP_XMAX_INVALID) != 0 {
            /*
             * No previous locker; we just insert our own TransactionId.
             *
             * Note that it's critical that this case be the first one checked,
             * because there are several blocks below that come back to this one
             * to implement certain optimizations; old_infomask might contain
             * other dirty bits in those cases, but we don't really care.
             */
            if is_update {
                new_xmax = add_to_xmax;
                if mode == LockTupleExclusive {
                    new_infomask2 |= HEAP_KEYS_UPDATED as uint16;
                }
            } else {
                new_infomask |= HEAP_XMAX_LOCK_ONLY as uint16;
                match mode {
                    LockTupleKeyShare => {
                        new_xmax = add_to_xmax;
                        new_infomask |= HEAP_XMAX_KEYSHR_LOCK as uint16;
                    }
                    LockTupleShare => {
                        new_xmax = add_to_xmax;
                        new_infomask |= HEAP_XMAX_SHR_LOCK as uint16;
                    }
                    LockTupleNoKeyExclusive => {
                        new_xmax = add_to_xmax;
                        new_infomask |= HEAP_XMAX_EXCL_LOCK as uint16;
                    }
                    LockTupleExclusive => {
                        new_xmax = add_to_xmax;
                        new_infomask |= HEAP_XMAX_EXCL_LOCK as uint16;
                        new_infomask2 |= HEAP_KEYS_UPDATED as uint16;
                    }
                    _ => {
                        /* new_xmax = InvalidTransactionId;	silence compiler */
                        elog!(ERROR, "invalid lock mode");
                    }
                }
            }
        } else if (old_infomask as c_int & HEAP_XMAX_IS_MULTI) != 0 {
            let new_status: MultiXactStatus;

            /*
             * Currently we don't allow XMAX_COMMITTED to be set for multis, so
             * cross-check.
             */
            Assert!((old_infomask as c_int & HEAP_XMAX_COMMITTED) == 0);

            /*
             * A multixact together with LOCK_ONLY set but neither lock bit set
             * (i.e. a pg_upgraded share locked tuple) cannot possibly be running
             * anymore.  This check is critical for databases upgraded by
             * pg_upgrade; both MultiXactIdIsRunning and MultiXactIdExpand assume
             * that such multis are never passed.
             */
            if HEAP_LOCKED_UPGRADED(old_infomask) {
                /* uint16 &= int, |= int: computed in int and truncated, as in the C */
                old_infomask = (old_infomask as c_int & !HEAP_XMAX_IS_MULTI) as uint16;
                old_infomask = (old_infomask as c_int | HEAP_XMAX_INVALID) as uint16;
                continue 'l5;
            }

            /*
             * If the XMAX is already a MultiXactId, then we need to expand it to
             * include add_to_xmax; but if all the members were lockers and are
             * all gone, we can do away with the IS_MULTI bit and just set
             * add_to_xmax as the only locker/updater.  If all lockers are gone
             * and we have an updater that aborted, we can also do without a
             * multi.
             *
             * The cost of doing GetMultiXactIdMembers would be paid by
             * MultiXactIdExpand if we weren't to do this, so this check is not
             * incurring extra work anyhow.
             */
            if !MultiXactIdIsRunning(xmax, HEAP_XMAX_IS_LOCKED_ONLY(old_infomask)) {
                if HEAP_XMAX_IS_LOCKED_ONLY(old_infomask)
                    || !TransactionIdDidCommit(MultiXactIdGetUpdateXid(xmax, old_infomask))
                {
                    /*
                     * Reset these bits and restart; otherwise fall through to
                     * create a new multi below.
                     */
                    /* uint16 &= int, |= int: computed in int and truncated, as in the C */
                    old_infomask = (old_infomask as c_int & !HEAP_XMAX_IS_MULTI) as uint16;
                    old_infomask = (old_infomask as c_int | HEAP_XMAX_INVALID) as uint16;
                    continue 'l5;
                }
            }

            new_status = get_mxact_status_for_lock(mode, is_update);

            new_xmax = MultiXactIdExpand(xmax as MultiXactId, add_to_xmax, new_status);
            GetMultiXactIdHintBits(new_xmax, &raw mut new_infomask, &raw mut new_infomask2);
        } else if (old_infomask as c_int & HEAP_XMAX_COMMITTED) != 0 {
            /*
             * It's a committed update, so we need to preserve him as updater of
             * the tuple.
             */
            let status: MultiXactStatus;
            let new_status: MultiXactStatus;

            if (old_infomask2 as c_int & HEAP_KEYS_UPDATED) != 0 {
                status = MultiXactStatusUpdate;
            } else {
                status = MultiXactStatusNoKeyUpdate;
            }

            new_status = get_mxact_status_for_lock(mode, is_update);

            /*
             * since it's not running, it's obviously impossible for the old
             * updater to be identical to the current one, so we need not check
             * for that case as we do in the block above.
             */
            new_xmax = MultiXactIdCreate(xmax, status, add_to_xmax, new_status);
            GetMultiXactIdHintBits(new_xmax, &raw mut new_infomask, &raw mut new_infomask2);
        } else if TransactionIdIsInProgress(xmax) {
            /*
             * If the XMAX is a valid, in-progress TransactionId, then we need to
             * create a new MultiXactId that includes both the old locker or
             * updater and our own TransactionId.
             */
            let new_status: MultiXactStatus;
            let old_status: MultiXactStatus;
            let old_mode: LockTupleMode;

            if HEAP_XMAX_IS_LOCKED_ONLY(old_infomask) {
                if HEAP_XMAX_IS_KEYSHR_LOCKED(old_infomask) {
                    old_status = MultiXactStatusForKeyShare;
                } else if HEAP_XMAX_IS_SHR_LOCKED(old_infomask) {
                    old_status = MultiXactStatusForShare;
                } else if HEAP_XMAX_IS_EXCL_LOCKED(old_infomask) {
                    if (old_infomask2 as c_int & HEAP_KEYS_UPDATED) != 0 {
                        old_status = MultiXactStatusForUpdate;
                    } else {
                        old_status = MultiXactStatusForNoKeyUpdate;
                    }
                } else {
                    /*
                     * LOCK_ONLY can be present alone only when a page has been
                     * upgraded by pg_upgrade.  But in that case,
                     * TransactionIdIsInProgress() should have returned false.  We
                     * assume it's no longer locked in this case.
                     */
                    elog!(WARNING, "LOCK_ONLY found for Xid in progress %u", xmax);
                    /* uint16 |= int, &= int: computed in int and truncated, as in the C */
                    old_infomask = (old_infomask as c_int | HEAP_XMAX_INVALID) as uint16;
                    old_infomask = (old_infomask as c_int & !HEAP_XMAX_LOCK_ONLY) as uint16;
                    continue 'l5;
                }
            } else {
                /* it's an update, but which kind? */
                if (old_infomask2 as c_int & HEAP_KEYS_UPDATED) != 0 {
                    old_status = MultiXactStatusUpdate;
                } else {
                    old_status = MultiXactStatusNoKeyUpdate;
                }
            }

            /* the int of TUPLOCK_from_mxstatus, converted to the enum */
            old_mode = TUPLOCK_from_mxstatus(old_status) as LockTupleMode;

            /*
             * If the lock to be acquired is for the same TransactionId as the
             * existing lock, there's an optimization possible: consider only the
             * strongest of both locks as the only one present, and restart.
             */
            if xmax == add_to_xmax {
                /*
                 * Note that it's not possible for the original tuple to be
                 * updated: we wouldn't be here because the tuple would have been
                 * invisible and we wouldn't try to update it.  As a subtlety,
                 * this code can also run when traversing an update chain to lock
                 * future versions of a tuple.  But we wouldn't be here either,
                 * because the add_to_xmax would be different from the original
                 * updater.
                 */
                Assert!(HEAP_XMAX_IS_LOCKED_ONLY(old_infomask));

                /* acquire the strongest of both */
                if mode < old_mode {
                    mode = old_mode;
                }
                /* mustn't touch is_update */

                /* uint16 |= int: computed in int and truncated, as in the C */
                old_infomask = (old_infomask as c_int | HEAP_XMAX_INVALID) as uint16;
                continue 'l5;
            }

            /* otherwise, just fall back to creating a new multixact */
            new_status = get_mxact_status_for_lock(mode, is_update);
            new_xmax = MultiXactIdCreate(xmax, old_status, add_to_xmax, new_status);
            GetMultiXactIdHintBits(new_xmax, &raw mut new_infomask, &raw mut new_infomask2);
        } else if !HEAP_XMAX_IS_LOCKED_ONLY(old_infomask) && TransactionIdDidCommit(xmax) {
            /*
             * It's a committed update, so we gotta preserve him as updater of the
             * tuple.
             */
            let status: MultiXactStatus;
            let new_status: MultiXactStatus;

            if (old_infomask2 as c_int & HEAP_KEYS_UPDATED) != 0 {
                status = MultiXactStatusUpdate;
            } else {
                status = MultiXactStatusNoKeyUpdate;
            }

            new_status = get_mxact_status_for_lock(mode, is_update);

            /*
             * since it's not running, it's obviously impossible for the old
             * updater to be identical to the current one, so we need not check
             * for that case as we do in the block above.
             */
            new_xmax = MultiXactIdCreate(xmax, status, add_to_xmax, new_status);
            GetMultiXactIdHintBits(new_xmax, &raw mut new_infomask, &raw mut new_infomask2);
        } else {
            /*
             * Can get here iff the locking/updating transaction was running when
             * the infomask was extracted from the tuple, but finished before
             * TransactionIdIsInProgress got to run.  Deal with it as if there was
             * no locker at all in the first place.
             */
            /* uint16 |= int: computed in int and truncated, as in the C */
            old_infomask = (old_infomask as c_int | HEAP_XMAX_INVALID) as uint16;
            continue 'l5;
        }
        break;
    }

    *result_infomask = new_infomask;
    *result_infomask2 = new_infomask2;
    *result_xmax = new_xmax;
}

/*
 * Subroutine for heap_lock_updated_tuple_rec.
 *
 * Given a hypothetical multixact status held by the transaction identified
 * with the given xid, does the current transaction need to wait, fail, or can
 * it continue if it wanted to acquire a lock of the given mode?  "needwait"
 * is set to true if waiting is necessary; if it can continue, then TM_Ok is
 * returned.  If the lock is already held by the current transaction, return
 * TM_SelfModified.  In case of a conflict with another transaction, a
 * different HeapTupleSatisfiesUpdate return code is returned.
 *
 * The held status is said to be hypothetical because it might correspond to a
 * lock held by a single Xid, i.e. not a real MultiXactId; we express it this
 * way for simplicity of API.
 */
unsafe fn test_lockmode_for_conflict(
    status: MultiXactStatus,
    xid: TransactionId,
    mode: LockTupleMode,
    tup: HeapTuple,
    needwait: *mut bool,
) -> TM_Result {
    let wantedstatus: MultiXactStatus;

    *needwait = false;
    wantedstatus = get_mxact_status_for_lock(mode, false);

    /*
     * Note: we *must* check TransactionIdIsInProgress before
     * TransactionIdDidAbort/Commit; see comment at top of heapam_visibility.c
     * for an explanation.
     */
    if TransactionIdIsCurrentTransactionId(xid) {
        /*
         * The tuple has already been locked by our own transaction.  This is
         * very rare but can happen if multiple transactions are trying to
         * lock an ancient version of the same tuple.
         */
        return TM_SelfModified;
    } else if TransactionIdIsInProgress(xid) {
        /*
         * If the locking transaction is running, what we do depends on
         * whether the lock modes conflict: if they do, then we must wait for
         * it to finish; otherwise we can fall through to lock this tuple
         * version without waiting.
         */
        if DoLockModesConflict(
            LOCKMODE_from_mxstatus(status),
            LOCKMODE_from_mxstatus(wantedstatus),
        ) {
            *needwait = true;
        }

        /*
         * If we set needwait above, then this value doesn't matter;
         * otherwise, this value signals to caller that it's okay to proceed.
         */
        return TM_Ok;
    } else if TransactionIdDidAbort(xid) {
        return TM_Ok;
    } else if TransactionIdDidCommit(xid) {
        /*
         * The other transaction committed.  If it was only a locker, then the
         * lock is completely gone now and we can return success; but if it
         * was an update, then what we do depends on whether the two lock
         * modes conflict.  If they conflict, then we must report error to
         * caller. But if they don't, we can fall through to allow the current
         * transaction to lock the tuple.
         *
         * Note: the reason we worry about ISUPDATE here is because as soon as
         * a transaction ends, all its locks are gone and meaningless, and
         * thus we can ignore them; whereas its updates persist.  In the
         * TransactionIdIsInProgress case, above, we don't need to check
         * because we know the lock is still "alive" and thus a conflict needs
         * always be checked.
         */
        if !ISUPDATE_from_mxstatus(status) {
            return TM_Ok;
        }

        if DoLockModesConflict(
            LOCKMODE_from_mxstatus(status),
            LOCKMODE_from_mxstatus(wantedstatus),
        ) {
            /* bummer */
            if !ItemPointerEquals(&raw const (*tup).t_self, &raw const (*(*tup).t_data).t_ctid) {
                return TM_Updated;
            } else {
                return TM_Deleted;
            }
        }

        return TM_Ok;
    }

    /* Not in progress, not aborted, not committed -- must have crashed */
    TM_Ok
}

/*
 * Recursive part of heap_lock_updated_tuple
 *
 * Fetch the tuple pointed to by tid in rel, and mark it as locked by the given
 * xid with the given mode; if this tuple is updated, recurse to lock the new
 * version as well.
 */
unsafe fn heap_lock_updated_tuple_rec(
    rel: Relation,
    mut priorXmax: TransactionId,
    tid: *const ItemPointerData,
    xid: TransactionId,
    mode: LockTupleMode,
) -> TM_Result {
    pg_func!(heap_lock_updated_tuple_rec);
    let mut result: TM_Result;
    /* uninitialized in the C; set by ItemPointerCopy */
    let mut tupid: ItemPointerData = zeroed();
    /* uninitialized in the C; t_self is set below, the rest by heap_fetch */
    let mut mytup: HeapTupleData = zeroed();
    /* uninitialized in the C; set by heap_fetch */
    let mut buf: Buffer = InvalidBuffer;
    let mut page: Page;
    let mut new_infomask: uint16;
    /* uninitialized in the C; set by compute_new_xmax_infomask */
    let mut new_infomask2: uint16 = 0;
    let mut old_infomask: uint16;
    let mut old_infomask2: uint16;
    let mut xmax: TransactionId;
    let mut new_xmax: TransactionId;
    let mut cleared_all_frozen: bool;
    let mut pinned_desired_page: bool;
    let mut vmbuffer: Buffer = InvalidBuffer;
    let mut unlock_vmbuffer: bool = false;
    let mut block: BlockNumber;

    /*
     * The C initializes cleared_all_frozen (= false); the loop assigns it
     * again before any read.
     */

    ItemPointerCopy(tid, &raw mut tupid);

    /*
     * The C's labels: "goto l4" is "continue 'l4", "goto next" is
     * "break 'next", "goto out_locked" is "break 'out_locked" and
     * "goto out_unlocked" is "break 'out_unlocked".
     */
    'out_unlocked: {
        'out_locked: {
            loop {
                new_infomask = 0;
                new_xmax = InvalidTransactionId;
                cleared_all_frozen = false;
                block = ItemPointerGetBlockNumber(&raw const tupid);
                ItemPointerCopy(&raw const tupid, &raw mut mytup.t_self);

                if !heap_fetch(rel, SnapshotAny(), &raw mut mytup, &raw mut buf, false) {
                    /*
                     * if we fail to find the updated version of the tuple, it's
                     * because it was vacuumed/pruned away after its creator
                     * transaction aborted.  So behave as if we got to the end of the
                     * chain, and there's no further tuple to lock: return success to
                     * caller.
                     */
                    result = TM_Ok;
                    break 'out_unlocked;
                }

                /* l4: */
                'l4: loop {
                    'next: {
                        CHECK_FOR_INTERRUPTS();

                        page = BufferGetPage(buf);

                        /*
                         * Before locking the buffer, pin the visibility map page if it
                         * appears to be necessary.  Since we haven't got the lock yet,
                         * someone else might be in the middle of changing this, so we'll need
                         * to recheck after we have the lock.
                         */
                        if PageIsAllVisible(page) {
                            visibilitymap_pin(rel, block, &raw mut vmbuffer);
                            pinned_desired_page = true;
                        } else {
                            pinned_desired_page = false;
                        }

                        LockBuffer(buf, BUFFER_LOCK_EXCLUSIVE);

                        /*
                         * If we didn't pin the visibility map page and the page has become
                         * all visible while we were busy locking the buffer, we'll have to
                         * unlock and re-lock, to avoid holding the buffer lock across I/O.
                         * That's a bit unfortunate, but hopefully shouldn't happen often.
                         *
                         * Note: in some paths through this function, we will reach here
                         * holding a pin on a vm page that may or may not be the one matching
                         * this page.  If this page isn't all-visible, we won't use the vm
                         * page, but we hold onto such a pin till the end of the function.
                         */
                        if !pinned_desired_page && PageIsAllVisible(page) {
                            LockBuffer(buf, BUFFER_LOCK_UNLOCK);
                            visibilitymap_pin(rel, block, &raw mut vmbuffer);
                            LockBuffer(buf, BUFFER_LOCK_EXCLUSIVE);
                        }

                        /*
                         * Check the tuple XMIN against prior XMAX, if any.  If we reached the
                         * end of the chain, we're done, so return success.
                         */
                        if TransactionIdIsValid(priorXmax)
                            && !TransactionIdEquals(HeapTupleHeaderGetXmin(mytup.t_data), priorXmax)
                        {
                            result = TM_Ok;
                            break 'out_locked;
                        }

                        /*
                         * Also check Xmin: if this tuple was created by an aborted
                         * (sub)transaction, then we already locked the last live one in the
                         * chain, thus we're done, so return success.
                         */
                        if TransactionIdDidAbort(HeapTupleHeaderGetXmin(mytup.t_data)) {
                            result = TM_Ok;
                            break 'out_locked;
                        }

                        old_infomask = (*mytup.t_data).t_infomask;
                        old_infomask2 = (*mytup.t_data).t_infomask2;
                        xmax = HeapTupleHeaderGetRawXmax(mytup.t_data);

                        /*
                         * If this tuple version has been updated or locked by some concurrent
                         * transaction(s), what we do depends on whether our lock mode
                         * conflicts with what those other transactions hold, and also on the
                         * status of them.
                         */
                        if (old_infomask as c_int & HEAP_XMAX_INVALID) == 0 {
                            let rawxmax: TransactionId;
                            /* uninitialized in the C; set by test_lockmode_for_conflict */
                            let mut needwait: bool = false;

                            rawxmax = HeapTupleHeaderGetRawXmax(mytup.t_data);
                            if (old_infomask as c_int & HEAP_XMAX_IS_MULTI) != 0 {
                                let nmembers: c_int;
                                let mut i: c_int;
                                /* uninitialized in the C; set by GetMultiXactIdMembers */
                                let mut members: *mut MultiXactMember = null_mut();

                                /*
                                 * We don't need a test for pg_upgrade'd tuples: this is only
                                 * applied to tuples after the first in an update chain.  Said
                                 * first tuple in the chain may well be locked-in-9.2-and-
                                 * pg_upgraded, but that one was already locked by our caller,
                                 * not us; and any subsequent ones cannot be because our
                                 * caller must necessarily have obtained a snapshot later than
                                 * the pg_upgrade itself.
                                 */
                                Assert!(!HEAP_LOCKED_UPGRADED((*mytup.t_data).t_infomask));

                                nmembers = GetMultiXactIdMembers(
                                    rawxmax,
                                    &raw mut members,
                                    false,
                                    HEAP_XMAX_IS_LOCKED_ONLY(old_infomask),
                                );
                                i = 0;
                                while i < nmembers {
                                    result = test_lockmode_for_conflict(
                                        (*members.add(i as usize)).status,
                                        (*members.add(i as usize)).xid,
                                        mode,
                                        &raw mut mytup,
                                        &raw mut needwait,
                                    );

                                    /*
                                     * If the tuple was already locked by ourselves in a
                                     * previous iteration of this (say heap_lock_tuple was
                                     * forced to restart the locking loop because of a change
                                     * in xmax), then we hold the lock already on this tuple
                                     * version and we don't need to do anything; and this is
                                     * not an error condition either.  We just need to skip
                                     * this tuple and continue locking the next version in the
                                     * update chain.
                                     */
                                    if result == TM_SelfModified {
                                        pfree(members as *mut c_void);
                                        break 'next;
                                    }

                                    if needwait {
                                        LockBuffer(buf, BUFFER_LOCK_UNLOCK);
                                        XactLockTableWait(
                                            (*members.add(i as usize)).xid,
                                            rel,
                                            &raw const mytup.t_self,
                                            XLTW_LockUpdated,
                                        );
                                        pfree(members as *mut c_void);
                                        continue 'l4;
                                    }
                                    if result != TM_Ok {
                                        pfree(members as *mut c_void);
                                        break 'out_locked;
                                    }
                                    i += 1;
                                }
                                if !members.is_null() {
                                    pfree(members as *mut c_void);
                                }
                            } else {
                                let status: MultiXactStatus;

                                /*
                                 * For a non-multi Xmax, we first need to compute the
                                 * corresponding MultiXactStatus by using the infomask bits.
                                 */
                                if HEAP_XMAX_IS_LOCKED_ONLY(old_infomask) {
                                    if HEAP_XMAX_IS_KEYSHR_LOCKED(old_infomask) {
                                        status = MultiXactStatusForKeyShare;
                                    } else if HEAP_XMAX_IS_SHR_LOCKED(old_infomask) {
                                        status = MultiXactStatusForShare;
                                    } else if HEAP_XMAX_IS_EXCL_LOCKED(old_infomask) {
                                        if (old_infomask2 as c_int & HEAP_KEYS_UPDATED) != 0 {
                                            status = MultiXactStatusForUpdate;
                                        } else {
                                            status = MultiXactStatusForNoKeyUpdate;
                                        }
                                    } else {
                                        /*
                                         * LOCK_ONLY present alone (a pg_upgraded tuple marked
                                         * as share-locked in the old cluster) shouldn't be
                                         * seen in the middle of an update chain.
                                         */
                                        elog!(ERROR, "invalid lock status in tuple");
                                    }
                                } else {
                                    /* it's an update, but which kind? */
                                    if (old_infomask2 as c_int & HEAP_KEYS_UPDATED) != 0 {
                                        status = MultiXactStatusUpdate;
                                    } else {
                                        status = MultiXactStatusNoKeyUpdate;
                                    }
                                }

                                result = test_lockmode_for_conflict(
                                    status,
                                    rawxmax,
                                    mode,
                                    &raw mut mytup,
                                    &raw mut needwait,
                                );

                                /*
                                 * If the tuple was already locked by ourselves in a previous
                                 * iteration of this (say heap_lock_tuple was forced to
                                 * restart the locking loop because of a change in xmax), then
                                 * we hold the lock already on this tuple version and we don't
                                 * need to do anything; and this is not an error condition
                                 * either.  We just need to skip this tuple and continue
                                 * locking the next version in the update chain.
                                 */
                                if result == TM_SelfModified {
                                    break 'next;
                                }

                                if needwait {
                                    LockBuffer(buf, BUFFER_LOCK_UNLOCK);
                                    XactLockTableWait(
                                        rawxmax,
                                        rel,
                                        &raw const mytup.t_self,
                                        XLTW_LockUpdated,
                                    );
                                    continue 'l4;
                                }
                                if result != TM_Ok {
                                    break 'out_locked;
                                }
                            }
                        }

                        /* compute the new Xmax and infomask values for the tuple ... */
                        compute_new_xmax_infomask(
                            xmax,
                            old_infomask,
                            (*mytup.t_data).t_infomask2,
                            xid,
                            mode,
                            false,
                            &raw mut new_xmax,
                            &raw mut new_infomask,
                            &raw mut new_infomask2,
                        );

                        if PageIsAllVisible(page) {
                            LockBuffer(vmbuffer, BUFFER_LOCK_EXCLUSIVE);
                            unlock_vmbuffer = true;
                        }

                        START_CRIT_SECTION();

                        /* ... and set them */
                        HeapTupleHeaderSetXmax(mytup.t_data, new_xmax);
                        /* uint16 &= int: computed in int and truncated, as in the C */
                        (*mytup.t_data).t_infomask =
                            ((*mytup.t_data).t_infomask as c_int & !HEAP_XMAX_BITS) as uint16;
                        (*mytup.t_data).t_infomask2 =
                            ((*mytup.t_data).t_infomask2 as c_int & !HEAP_KEYS_UPDATED) as uint16;
                        (*mytup.t_data).t_infomask |= new_infomask;
                        (*mytup.t_data).t_infomask2 |= new_infomask2;

                        MarkBufferDirty(buf);

                        if PageIsAllVisible(page) {
                            /* It's possible all-frozen was already clear */
                            if visibilitymap_clear(
                                rel,
                                block,
                                vmbuffer,
                                VISIBILITYMAP_ALL_FROZEN as uint8,
                            ) {
                                cleared_all_frozen = true;
                            }
                        }

                        /* XLOG stuff */
                        if RelationNeedsWAL(rel) {
                            /* uninitialized in the C; its 8 bytes are all assigned below */
                            let mut xlrec: xl_heap_lock_updated = zeroed();
                            let recptr: XLogRecPtr;

                            XLogBeginInsert();
                            XLogRegisterBuffer(
                                HEAP_LOCK_BLKREF_HEAP as uint8,
                                buf,
                                REGBUF_STANDARD as uint8,
                            );

                            xlrec.offnum = ItemPointerGetOffsetNumber(&raw const mytup.t_self);
                            xlrec.xmax = new_xmax;
                            xlrec.infobits_set = compute_infobits(new_infomask, new_infomask2);
                            xlrec.flags = (if cleared_all_frozen {
                                XLH_LOCK_ALL_FROZEN_CLEARED
                            } else {
                                0
                            }) as uint8;

                            XLogRegisterData(
                                &raw const xlrec as *const c_void,
                                SizeOfHeapLockUpdated as uint32,
                            );

                            if cleared_all_frozen {
                                XLogRegisterBuffer(HEAP_LOCK_BLKREF_VM as uint8, vmbuffer, 0);
                            }

                            recptr =
                                XLogInsert(RM_HEAP2_ID as RmgrId, XLOG_HEAP2_LOCK_UPDATED as uint8);

                            PageSetLSN(page, recptr);

                            if cleared_all_frozen {
                                PageSetLSN(BufferGetPage(vmbuffer), recptr);
                            }
                        }

                        END_CRIT_SECTION();

                        /* release VM lock first, since it covers many heap blocks */
                        if unlock_vmbuffer {
                            LockBuffer(vmbuffer, BUFFER_LOCK_UNLOCK);
                            unlock_vmbuffer = false;
                        }
                    }

                    /* next: */
                    /* if we find the end of update chain, we're done. */
                    if ((*mytup.t_data).t_infomask as c_int & HEAP_XMAX_INVALID) != 0
                        || HeapTupleHeaderIndicatesMovedPartitions(mytup.t_data)
                        || ItemPointerEquals(
                            &raw const mytup.t_self,
                            &raw const (*mytup.t_data).t_ctid,
                        )
                        || HeapTupleHeaderIsOnlyLocked(mytup.t_data)
                    {
                        result = TM_Ok;
                        break 'out_locked;
                    }

                    /* tail recursion */
                    priorXmax = HeapTupleHeaderGetUpdateXid(mytup.t_data);
                    ItemPointerCopy(&raw const (*mytup.t_data).t_ctid, &raw mut tupid);
                    UnlockReleaseBuffer(buf);
                    break;
                }
            }

            /* result = TM_Ok;  (unreachable in the C too: the for (;;) above only leaves by goto) */
        }

        /* out_locked: */
        UnlockReleaseBuffer(buf);
    }

    /* out_unlocked: */
    if vmbuffer != InvalidBuffer {
        ReleaseBuffer(vmbuffer);
    }
    Assert!(!unlock_vmbuffer);

    result
}

/*
 * heap_lock_updated_tuple
 *		Follow update chain when locking an updated tuple, acquiring locks (row
 *		marks) on the updated versions.
 *
 * 'prior_infomask', 'prior_raw_xmax' and 'prior_ctid' are the corresponding
 * fields from the initial tuple.  We will lock the tuples starting from the
 * one that 'prior_ctid' points to.  Note: This function does not lock the
 * initial tuple itself.
 *
 * This function doesn't check visibility, it just unconditionally marks the
 * tuple(s) as locked.  If any tuple in the updated chain is being deleted
 * concurrently (or updated with the key being modified), sleep until the
 * transaction doing it is finished.
 *
 * Note that we don't acquire heavyweight tuple locks on the tuples we walk
 * when we have to wait for other transactions to release them, as opposed to
 * what heap_lock_tuple does.  The reason is that having more than one
 * transaction walking the chain is probably uncommon enough that risk of
 * starvation is not likely: one of the preconditions for being here is that
 * the snapshot in use predates the update that created this tuple (because we
 * started at an earlier version of the tuple), but at the same time such a
 * transaction cannot be using repeatable read or serializable isolation
 * levels, because that would lead to a serializability failure.
 */
unsafe fn heap_lock_updated_tuple(
    rel: Relation,
    prior_infomask: uint16,
    prior_raw_xmax: TransactionId,
    prior_ctid: *const ItemPointerData,
    xid: TransactionId,
    mode: LockTupleMode,
) -> TM_Result {
    INJECTION_POINT(c"heap_lock_updated_tuple".as_ptr(), null_mut());

    /*
     * If the tuple has moved into another partition (effectively a delete)
     * stop here.
     */
    if !ItemPointerIndicatesMovedPartitions(prior_ctid) {
        let prior_xmax: TransactionId;

        /*
         * If this is the first possibly-multixact-able operation in the
         * current transaction, set my per-backend OldestMemberMXactId
         * setting. We can be certain that the transaction will never become a
         * member of any older MultiXactIds than that.  (We have to do this
         * even if we end up just using our own TransactionId below, since
         * some other backend could incorporate our XID into a MultiXact
         * immediately afterwards.)
         */
        MultiXactIdSetOldestMember();

        prior_xmax = if (prior_infomask as c_int & HEAP_XMAX_IS_MULTI) != 0 {
            MultiXactIdGetUpdateXid(prior_raw_xmax, prior_infomask)
        } else {
            prior_raw_xmax
        };
        return heap_lock_updated_tuple_rec(rel, prior_xmax, prior_ctid, xid, mode);
    }

    /* nothing to lock */
    TM_Ok
}

/*
 *	heap_finish_speculative - mark speculative insertion as successful
 *
 * To successfully finish a speculative insertion we have to clear speculative
 * token from tuple.  To do so the t_ctid field, which will contain a
 * speculative token value, is modified in place to point to the tuple itself,
 * which is characteristic of a newly inserted ordinary tuple.
 *
 * NB: It is not ok to commit without either finishing or aborting a
 * speculative insertion.  We could treat speculative tuples of committed
 * transactions implicitly as completed, but then we would have to be prepared
 * to deal with speculative tokens on committed tuples.  That wouldn't be
 * difficult - no-one looks at the ctid field of a tuple with invalid xmax -
 * but clearing the token at completion isn't very expensive either.
 * An explicit confirmation WAL record also makes logical decoding simpler.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_finish_speculative(relation: Relation, tid: *const ItemPointerData) {
    pg_func!(heap_finish_speculative);
    let buffer: Buffer;
    let page: Page;
    let offnum: OffsetNumber;
    let lp: ItemId;
    let htup: HeapTupleHeader;

    buffer = ReadBuffer(relation, ItemPointerGetBlockNumber(tid));
    LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE);
    page = BufferGetPage(buffer);

    offnum = ItemPointerGetOffsetNumber(tid);
    if (offnum as c_int) < 1 || offnum > PageGetMaxOffsetNumber(page) {
        elog!(ERROR, "offnum out of range");
    }
    lp = PageGetItemId(page, offnum);
    if !ItemIdIsNormal(lp) {
        elog!(ERROR, "invalid lp");
    }

    htup = PageGetItem(page, lp) as HeapTupleHeader;

    /* NO EREPORT(ERROR) from here till changes are logged */
    START_CRIT_SECTION();

    Assert!(HeapTupleHeaderIsSpeculative(htup));

    MarkBufferDirty(buffer);

    /*
     * Replace the speculative insertion token with a real t_ctid, pointing to
     * itself like it does on regular tuples.
     */
    (*htup).t_ctid = *tid;

    /* XLOG stuff */
    if RelationNeedsWAL(relation) {
        /* uninitialized in the C; its 2 bytes are all assigned below */
        let mut xlrec: xl_heap_confirm = zeroed();
        let recptr: XLogRecPtr;

        xlrec.offnum = ItemPointerGetOffsetNumber(tid);

        XLogBeginInsert();

        /* We want the same filtering on this as on a plain insert */
        XLogSetRecordFlags(XLOG_INCLUDE_ORIGIN as uint8);

        XLogRegisterData(
            &raw const xlrec as *const c_void,
            SizeOfHeapConfirm as uint32,
        );
        XLogRegisterBuffer(0, buffer, REGBUF_STANDARD as uint8);

        recptr = XLogInsert(RM_HEAP_ID as RmgrId, XLOG_HEAP_CONFIRM as uint8);

        PageSetLSN(page, recptr);
    }

    END_CRIT_SECTION();

    UnlockReleaseBuffer(buffer);
}

/*
 *	heap_abort_speculative - kill a speculatively inserted tuple
 *
 * Marks a tuple that was speculatively inserted in the same command as dead,
 * by setting its xmin as invalid.  That makes it immediately appear as dead
 * to all transactions, including our own.  In particular, it makes
 * HeapTupleSatisfiesDirty() regard the tuple as dead, so that another backend
 * inserting a duplicate key value won't unnecessarily wait for our whole
 * transaction to finish (it'll just wait for our speculative insertion to
 * finish).
 *
 * Killing the tuple prevents "unprincipled deadlocks", which are deadlocks
 * that arise due to a mutual dependency that is not user visible.  By
 * definition, unprincipled deadlocks cannot be prevented by the user
 * reordering lock acquisition in client code, because the implementation level
 * lock acquisitions are not under the user's direct control.  If speculative
 * inserters did not take this precaution, then under high concurrency they
 * could deadlock with each other, which would not be acceptable.
 *
 * This is somewhat redundant with heap_delete, but we prefer to have a
 * dedicated routine with stripped down requirements.  Note that this is also
 * used to delete the TOAST tuples created during speculative insertion.
 *
 * This routine does not affect logical decoding as it only looks at
 * confirmation records.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_abort_speculative(relation: Relation, tid: *const ItemPointerData) {
    pg_func!(heap_abort_speculative);
    let xid: TransactionId = GetCurrentTransactionId();
    let lp: ItemId;
    /* uninitialized in the C; every field is assigned below */
    let mut tp: HeapTupleData = zeroed();
    let page: Page;
    let block: BlockNumber;
    let buffer: Buffer;

    Assert!(ItemPointerIsValid(tid));

    block = ItemPointerGetBlockNumber(tid);
    buffer = ReadBuffer(relation, block);
    page = BufferGetPage(buffer);

    LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE);

    /*
     * Page can't be all visible, we just inserted into it, and are still
     * running.
     */
    Assert!(!PageIsAllVisible(page));

    lp = PageGetItemId(page, ItemPointerGetOffsetNumber(tid));
    Assert!(ItemIdIsNormal(lp));

    tp.t_tableOid = RelationGetRelid(relation);
    tp.t_data = PageGetItem(page, lp) as HeapTupleHeader;
    tp.t_len = ItemIdGetLength(lp) as uint32;
    tp.t_self = *tid;

    /*
     * Sanity check that the tuple really is a speculatively inserted tuple,
     * inserted by us.
     */
    if (*tp.t_data).t_choice.t_heap.t_xmin != xid {
        elog!(
            ERROR,
            "attempted to kill a tuple inserted by another transaction"
        );
    }
    if !(IsToastRelation(relation) || HeapTupleHeaderIsSpeculative(tp.t_data)) {
        elog!(ERROR, "attempted to kill a non-speculative tuple");
    }
    Assert!(!HeapTupleHeaderIsHeapOnly(tp.t_data));

    /*
     * No need to check for serializable conflicts here.  There is never a
     * need for a combo CID, either.  No need to extract replica identity, or
     * do anything special with infomask bits.
     */

    START_CRIT_SECTION();

    /*
     * The tuple will become DEAD immediately.  Flag that this page is a
     * candidate for pruning by setting xmin to TransactionXmin. While not
     * immediately prunable, it is the oldest xid we can cheaply determine
     * that's safe against wraparound / being older than the table's
     * relfrozenxid.  To defend against the unlikely case of a new relation
     * having a newer relfrozenxid than our TransactionXmin, use relfrozenxid
     * if so (vacuum can't subsequently move relfrozenxid to beyond
     * TransactionXmin, so there's no race here).
     */
    Assert!(TransactionIdIsValid(TransactionXmin));
    {
        let relfrozenxid: TransactionId = (*(*relation).rd_rel).relfrozenxid;
        let prune_xid: TransactionId;

        if TransactionIdPrecedes(TransactionXmin, relfrozenxid) {
            prune_xid = relfrozenxid;
        } else {
            prune_xid = TransactionXmin;
        }
        PageSetPrunable(page, prune_xid);
    }

    /* store transaction information of xact deleting the tuple */
    /* uint16 &= int: computed in int and truncated, as in the C */
    (*tp.t_data).t_infomask =
        ((*tp.t_data).t_infomask as c_int & !(HEAP_XMAX_BITS | HEAP_MOVED)) as uint16;
    (*tp.t_data).t_infomask2 = ((*tp.t_data).t_infomask2 as c_int & !HEAP_KEYS_UPDATED) as uint16;

    /*
     * Set the tuple header xmin to InvalidTransactionId.  This makes the
     * tuple immediately invisible everyone.  (In particular, to any
     * transactions waiting on the speculative token, woken up later.)
     */
    HeapTupleHeaderSetXmin(tp.t_data, InvalidTransactionId);

    /* Clear the speculative insertion token too */
    (*tp.t_data).t_ctid = tp.t_self;

    MarkBufferDirty(buffer);

    /*
     * XLOG stuff
     *
     * The WAL records generated here match heap_delete().  The same recovery
     * routines are used.
     */
    if RelationNeedsWAL(relation) {
        /* uninitialized in the C; its 8 bytes are all assigned below */
        let mut xlrec: xl_heap_delete = zeroed();
        let recptr: XLogRecPtr;

        xlrec.flags = XLH_DELETE_IS_SUPER as uint8;
        xlrec.infobits_set = compute_infobits((*tp.t_data).t_infomask, (*tp.t_data).t_infomask2);
        xlrec.offnum = ItemPointerGetOffsetNumber(&raw const tp.t_self);
        xlrec.xmax = xid;

        XLogBeginInsert();
        XLogRegisterData(
            &raw const xlrec as *const c_void,
            SizeOfHeapDelete as uint32,
        );
        XLogRegisterBuffer(0, buffer, REGBUF_STANDARD as uint8);

        /* No replica identity & replication origin logged */

        recptr = XLogInsert(RM_HEAP_ID as RmgrId, XLOG_HEAP_DELETE as uint8);

        PageSetLSN(page, recptr);
    }

    END_CRIT_SECTION();

    LockBuffer(buffer, BUFFER_LOCK_UNLOCK);

    if HeapTupleHasExternal(&raw const tp) {
        Assert!(!IsToastRelation(relation));
        heap_toast_delete(relation, &raw mut tp, true);
    }

    /*
     * Never need to mark tuple for invalidation, since catalogs don't support
     * speculative insertion
     */

    /* Now we can release the buffer */
    ReleaseBuffer(buffer);

    /* count deletion, as we counted the insertion too */
    pgstat_count_heap_delete(relation);
}

/*
 * heap_inplace_lock - protect inplace update from concurrent heap_update()
 *
 * Evaluate whether the tuple's state is compatible with a no-key update.
 * Current transaction rowmarks are fine, as is KEY SHARE from any
 * transaction.  If compatible, return true with the buffer exclusive-locked,
 * and the caller must release that by calling
 * heap_inplace_update_and_unlock(), calling heap_inplace_unlock(), or raising
 * an error.  Otherwise, call release_callback(arg), wait for blocking
 * transactions to end, and return false.
 *
 * Since this is intended for system catalogs and SERIALIZABLE doesn't cover
 * DDL, this doesn't guarantee any particular predicate locking.
 *
 * heap_delete() is a rarer source of blocking transactions (xwait).  We'll
 * wait for such a transaction just like for the normal heap_update() case.
 * Normal concurrent DROP commands won't cause that, because all inplace
 * updaters take some lock that conflicts with DROP.  An explicit SQL "DELETE
 * FROM pg_class" can cause it.  By waiting, if the concurrent transaction
 * executed both "DELETE FROM pg_class" and "INSERT INTO pg_class", our caller
 * can find the successor tuple.
 *
 * Readers of inplace-updated fields expect changes to those fields are
 * durable.  For example, vac_truncate_clog() reads datfrozenxid from
 * pg_database tuples via catalog snapshots.  A future snapshot must not
 * return a lower datfrozenxid for the same database OID (lower in the
 * FullTransactionIdPrecedes() sense).  We achieve that since no update of a
 * tuple can start while we hold a lock on its buffer.  In cases like
 * BEGIN;GRANT;CREATE INDEX;COMMIT we're inplace-updating a tuple visible only
 * to this transaction.  ROLLBACK then is one case where it's okay to lose
 * inplace updates.  (Restoring relhasindex=false on ROLLBACK is fine, since
 * any concurrent CREATE INDEX would have blocked, then inplace-updated the
 * committed tuple.)
 *
 * In principle, we could avoid waiting by overwriting every tuple in the
 * updated tuple chain.  Reader expectations permit updating a tuple only if
 * it's aborted, is the tail of the chain, or we already updated the tuple
 * referenced in its t_ctid.  Hence, we would need to overwrite the tuples in
 * order from tail to head.  That would imply either (a) mutating all tuples
 * in one critical section or (b) accepting a chance of partial completion.
 * Partial completion of a relfrozenxid update would have the weird
 * consequence that the table's next VACUUM could see the table's relfrozenxid
 * move forward between vacuum_get_cutoffs() and finishing.
 */
#[unsafe(no_mangle)]
#[allow(clippy::if_same_then_else)] /* the C's if/else-if chain, kept */
pub unsafe extern "C" fn heap_inplace_lock(
    relation: Relation,
    oldtup_ptr: HeapTuple,
    buffer: Buffer,
    release_callback: Option<unsafe extern "C" fn(arg1: *mut c_void)>,
    arg: *mut c_void,
) -> bool {
    pg_func!(heap_inplace_lock);
    let mut oldtup: HeapTupleData = *oldtup_ptr; /* minimize diff vs. heap_update() */
    let result: TM_Result;
    let ret: bool;

    /* #ifdef USE_ASSERT_CHECKING */
    if ASSERT_CHECKING {
        if RelationGetRelid(relation) == RelationRelationId as Oid {
            check_inplace_rel_lock(oldtup_ptr);
        }
    }
    /* #endif */

    Assert!(BufferIsValid(buffer));

    /*
     * Register shared cache invals if necessary.  Other sessions may finish
     * inplace updates of this tuple between this step and LockTuple().  Since
     * inplace updates don't change cache keys, that's harmless.
     *
     * While it's tempting to register invals only after confirming we can
     * return true, the following obstacle precludes reordering steps that
     * way.  Registering invals might reach a CatalogCacheInitializeCache()
     * that locks "buffer".  That would hang indefinitely if running after our
     * own LockBuffer().  Hence, we must register invals before LockBuffer().
     */
    CacheInvalidateHeapTupleInplace(relation, oldtup_ptr);

    LockTuple(relation, &raw const oldtup.t_self, InplaceUpdateTupleLock);
    LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE);

    /*----------
     * Interpret HeapTupleSatisfiesUpdate() like heap_update() does, except:
     *
     * - wait unconditionally
     * - already locked tuple above, since inplace needs that unconditionally
     * - don't recheck header after wait: simpler to defer to next iteration
     * - don't try to continue even if the updater aborts: likewise
     * - no crosscheck
     */
    result = HeapTupleSatisfiesUpdate(&raw mut oldtup, GetCurrentCommandId(false), buffer);

    if result == TM_Invisible {
        /* no known way this can happen */
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg_internal!("attempted to overwrite invisible tuple")
        );
    } else if result == TM_SelfModified {
        /*
         * CREATE INDEX might reach this if an expression is silly enough to
         * call e.g. SELECT ... FROM pg_class FOR SHARE.  C code of other SQL
         * statements might get here after a heap_update() of the same row, in
         * the absence of an intervening CommandCounterIncrement().
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "tuple to be updated was already modified by an operation triggered by the current command"
            )
        );
    } else if result == TM_BeingModified {
        let xwait: TransactionId;
        let infomask: uint16;

        xwait = HeapTupleHeaderGetRawXmax(oldtup.t_data);
        infomask = (*oldtup.t_data).t_infomask;

        if (infomask as c_int & HEAP_XMAX_IS_MULTI) != 0 {
            let lockmode: LockTupleMode = LockTupleNoKeyExclusive;
            let mxact_status: MultiXactStatus = MultiXactStatusNoKeyUpdate;
            /* uninitialized in the C; set by MultiXactIdWait */
            let mut remain: c_int = 0;

            if DoesMultiXactIdConflict(xwait as MultiXactId, infomask, lockmode, null_mut()) {
                LockBuffer(buffer, BUFFER_LOCK_UNLOCK);
                release_callback.unwrap_unchecked()(arg);
                ret = false;
                MultiXactIdWait(
                    xwait as MultiXactId,
                    mxact_status,
                    infomask,
                    relation,
                    &raw const oldtup.t_self,
                    XLTW_Update,
                    &raw mut remain,
                );
            } else {
                ret = true;
            }
        } else if TransactionIdIsCurrentTransactionId(xwait) {
            ret = true;
        } else if HEAP_XMAX_IS_KEYSHR_LOCKED(infomask) {
            ret = true;
        } else {
            LockBuffer(buffer, BUFFER_LOCK_UNLOCK);
            release_callback.unwrap_unchecked()(arg);
            ret = false;
            XactLockTableWait(xwait, relation, &raw const oldtup.t_self, XLTW_Update);
        }
    } else {
        ret = result == TM_Ok;
        if !ret {
            LockBuffer(buffer, BUFFER_LOCK_UNLOCK);
            release_callback.unwrap_unchecked()(arg);
        }
    }

    /*
     * GetCatalogSnapshot() relies on invalidation messages to know when to
     * take a new snapshot.  COMMIT of xwait is responsible for sending the
     * invalidation.  We're not acquiring heavyweight locks sufficient to
     * block if not yet sent, so we must take a new snapshot to ensure a later
     * attempt has a fair chance.  While we don't need this if xwait aborted,
     * don't bother optimizing that.
     */
    if !ret {
        UnlockTuple(relation, &raw const oldtup.t_self, InplaceUpdateTupleLock);
        ForgetInplace_Inval();
        InvalidateCatalogSnapshot();
    }
    ret
}

/*
 * heap_inplace_update_and_unlock - core of systable_inplace_update_finish
 *
 * The tuple cannot change size, and therefore its header fields and null
 * bitmap (if any) don't change either.
 *
 * Since we hold LOCKTAG_TUPLE, no updater has a local copy of this tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_inplace_update_and_unlock(
    relation: Relation,
    oldtup: HeapTuple,
    tuple: HeapTuple,
    buffer: Buffer,
) {
    pg_func!(heap_inplace_update_and_unlock);
    let htup: HeapTupleHeader = (*oldtup).t_data;
    let oldlen: uint32;
    let newlen: uint32;
    let dst: *mut c_char;
    let src: *mut c_char;
    let mut nmsgs: c_int = 0;
    let mut invalMessages: *mut SharedInvalidationMessage = null_mut();
    let mut RelcacheInitFileInval: bool = false;

    Assert!(ItemPointerEquals(
        &raw const (*oldtup).t_self,
        &raw const (*tuple).t_self
    ));
    /* uint32 - uint8 (promoted to int, then converted): computed in uint32 */
    oldlen = (*oldtup).t_len.wrapping_sub((*htup).t_hoff as uint32);
    newlen = (*tuple)
        .t_len
        .wrapping_sub((*(*tuple).t_data).t_hoff as uint32);
    if oldlen != newlen || (*htup).t_hoff != (*(*tuple).t_data).t_hoff {
        elog!(ERROR, "wrong tuple length");
    }

    dst = (htup as *mut c_char).wrapping_add((*htup).t_hoff as usize);
    src = ((*tuple).t_data as *mut c_char).wrapping_add((*(*tuple).t_data).t_hoff as usize);

    /* Like RecordTransactionCommit(), log only if needed */
    if XLogStandbyInfoActive() {
        nmsgs =
            inplaceGetInvalidationMessages(&raw mut invalMessages, &raw mut RelcacheInitFileInval);
    }

    /*
     * Unlink relcache init files as needed.  If unlinking, acquire
     * RelCacheInitLock until after associated invalidations.  By doing this
     * in advance, if we checkpoint and then crash between inplace
     * XLogInsert() and inval, we don't rely on StartupXLOG() ->
     * RelationCacheInitFileRemove().  That uses elevel==LOG, so replay would
     * neglect to PANIC on EIO.
     */
    PreInplace_Inval();

    /*----------
     * NO EREPORT(ERROR) from here till changes are complete
     *
     * Our exclusive buffer lock won't stop a reader having already pinned and
     * checked visibility for this tuple. With the usual order of changes
     * (i.e. updating the buffer contents before WAL logging), a reader could
     * observe our not-yet-persistent update to relfrozenxid and update
     * datfrozenxid based on that. A crash in that moment could allow
     * datfrozenxid to overtake relfrozenxid:
     *
     * ["D" is a VACUUM (ONLY_DATABASE_STATS)]
     * ["R" is a VACUUM tbl]
     * D: vac_update_datfrozenxid() -> systable_beginscan(pg_class)
     * D: systable_getnext() returns pg_class tuple of tbl
     * R: memcpy() into pg_class tuple of tbl
     * D: raise pg_database.datfrozenxid, XLogInsert(), finish
     * [crash]
     * [recovery restores datfrozenxid w/o relfrozenxid]
     *
     * We avoid that by using a temporary copy of the buffer to hide our
     * change from other backends until the change has been WAL-logged. We
     * apply our change to the temporary copy and WAL-log it, before modifying
     * the real page. That way any action a reader of the in-place-updated
     * value takes will be WAL logged after this change.
     */
    START_CRIT_SECTION();

    MarkBufferDirty(buffer);

    /* XLOG stuff */
    if RelationNeedsWAL(relation) {
        /*
         * uninitialized in the C; zeroed so its padding is deterministic:
         * the 20 registered bytes (MinSizeOfHeapInplace) hold padding at
         * bytes 2-3 (after offnum) and 13-15 (after relcacheInitFileInval);
         * every field is assigned below
         */
        let mut xlrec: xl_heap_inplace = zeroed();
        /*
         * uninitialized in the C; only [0, lower) and [upper, BLCKSZ) are
         * written, and REGBUF_STANDARD leaves the hole between them out of
         * the record
         */
        let mut copied_buffer: MaybeUninit<PGAlignedBlock> = MaybeUninit::uninit();
        let origdata: *mut c_char = BufferGetBlock(buffer) as *mut c_char;
        let page: Page = BufferGetPage(buffer);
        let lower: uint16 = (*(page as PageHeader)).pd_lower;
        let upper: uint16 = (*(page as PageHeader)).pd_upper;
        let dst_offset_in_block: usize; /* uintptr_t */
        let mut rlocator: MaybeUninit<RelFileLocator> = MaybeUninit::uninit();
        let mut forkno: MaybeUninit<ForkNumber> = MaybeUninit::uninit();
        let mut blkno: MaybeUninit<BlockNumber> = MaybeUninit::uninit();
        let recptr: XLogRecPtr;
        /* copied_buffer.data */
        let copied_data: *mut c_char =
            (&raw mut (*copied_buffer.as_mut_ptr()).data).cast::<c_char>();

        xlrec.offnum = ItemPointerGetOffsetNumber(&raw const (*tuple).t_self);
        xlrec.dbId = MyDatabaseId;
        xlrec.tsId = MyDatabaseTableSpace;
        xlrec.relcacheInitFileInval = RelcacheInitFileInval;
        xlrec.nmsgs = nmsgs;

        XLogBeginInsert();
        XLogRegisterData(
            &raw const xlrec as *const c_void,
            MinSizeOfHeapInplace as uint32,
        );
        if nmsgs != 0 {
            /* int * size_t is computed in size_t, then passed as uint32 */
            XLogRegisterData(
                invalMessages as *const c_void,
                (nmsgs as usize).wrapping_mul(size_of::<SharedInvalidationMessage>()) as uint32,
            );
        }

        /* register block matching what buffer will look like after changes */
        memcpy(
            copied_data as *mut c_void,
            origdata as *const c_void,
            lower as usize,
        );
        /* BLCKSZ - upper is computed in int, then converted to size_t */
        memcpy(
            copied_data.wrapping_add(upper as usize) as *mut c_void,
            origdata.wrapping_add(upper as usize) as *const c_void,
            (BLCKSZ.wrapping_sub(upper as c_int)) as usize,
        );
        /* a pointer difference (ptrdiff_t), converted to uintptr_t */
        dst_offset_in_block = (dst as usize).wrapping_sub(origdata as usize);
        memcpy(
            copied_data.wrapping_add(dst_offset_in_block) as *mut c_void,
            src as *const c_void,
            newlen as usize,
        );
        BufferGetTag(
            buffer,
            rlocator.as_mut_ptr(),
            forkno.as_mut_ptr(),
            blkno.as_mut_ptr(),
        );
        Assert!(forkno.assume_init() == MAIN_FORKNUM);
        XLogRegisterBlock(
            0,
            rlocator.as_mut_ptr(),
            forkno.assume_init(),
            blkno.assume_init(),
            copied_data as *const PageData,
            REGBUF_STANDARD as uint8,
        );
        XLogRegisterBufData(0, src as *const c_void, newlen);

        /* inplace updates aren't decoded atm, don't log the origin */

        recptr = XLogInsert(RM_HEAP_ID as RmgrId, XLOG_HEAP_INPLACE as uint8);

        PageSetLSN(page, recptr);
    }

    memcpy(dst as *mut c_void, src as *const c_void, newlen as usize);

    LockBuffer(buffer, BUFFER_LOCK_UNLOCK);

    /*
     * Send invalidations to shared queue.  SearchSysCacheLocked1() assumes we
     * do this before UnlockTuple().
     */
    AtInplace_Inval();

    END_CRIT_SECTION();
    UnlockTuple(relation, &raw const (*tuple).t_self, InplaceUpdateTupleLock);

    AcceptInvalidationMessages(); /* local processing of just-sent inval */

    /*
     * Queue a transactional inval, for logical decoding and for third-party
     * code that might have been relying on it since long before inplace
     * update adopted immediate invalidation.  See README.tuplock section
     * "Reading inplace-updated columns" for logical decoding details.
     */
    if !IsBootstrapProcessingMode() {
        CacheInvalidateHeapTuple(relation, tuple, null_mut());
    }
}

/*
 * heap_inplace_unlock - reverse of heap_inplace_lock
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_inplace_unlock(
    relation: Relation,
    oldtup: HeapTuple,
    buffer: Buffer,
) {
    LockBuffer(buffer, BUFFER_LOCK_UNLOCK);
    UnlockTuple(
        relation,
        &raw const (*oldtup).t_self,
        InplaceUpdateTupleLock,
    );
    ForgetInplace_Inval();
}

const FRM_NOOP: c_int = 0x0001;
const FRM_INVALIDATE_XMAX: c_int = 0x0002;
const FRM_RETURN_IS_XID: c_int = 0x0004;
const FRM_RETURN_IS_MULTI: c_int = 0x0008;
const FRM_MARK_COMMITTED: c_int = 0x0010;

/*
 * FreezeMultiXactId
 *		Determine what to do during freezing when a tuple is marked by a
 *		MultiXactId.
 *
 * "flags" is an output value; it's used to tell caller what to do on return.
 * "pagefrz" is an input/output value, used to manage page level freezing.
 *
 * Possible values that we can set in "flags":
 * FRM_NOOP
 *		don't do anything -- keep existing Xmax
 * FRM_INVALIDATE_XMAX
 *		mark Xmax as InvalidTransactionId and set XMAX_INVALID flag.
 * FRM_RETURN_IS_XID
 *		The Xid return value is a single update Xid to set as xmax.
 * FRM_MARK_COMMITTED
 *		Xmax can be marked as HEAP_XMAX_COMMITTED
 * FRM_RETURN_IS_MULTI
 *		The return value is a new MultiXactId to set as new Xmax.
 *		(caller must obtain proper infomask bits using GetMultiXactIdHintBits)
 *
 * Caller delegates control of page freezing to us.  In practice we always
 * force freezing of caller's page unless FRM_NOOP processing is indicated.
 * We help caller ensure that XIDs < FreezeLimit and MXIDs < MultiXactCutoff
 * can never be left behind.  We freely choose when and how to process each
 * Multi, without ever violating the cutoff postconditions for freezing.
 *
 * It's useful to remove Multis on a proactive timeline (relative to freezing
 * XIDs) to keep MultiXact member SLRU buffer misses to a minimum.  It can also
 * be cheaper in the short run, for us, since we too can avoid SLRU buffer
 * misses through eager processing.
 *
 * NB: Creates a _new_ MultiXactId when FRM_RETURN_IS_MULTI is set, though only
 * when FreezeLimit and/or MultiXactCutoff cutoffs leave us with no choice.
 * This can usually be put off, which is usually enough to avoid it altogether.
 * Allocating new multis during VACUUM should be avoided on general principle;
 * only VACUUM can advance relminmxid, so allocating new Multis here comes with
 * its own special risks.
 *
 * NB: Caller must maintain "no freeze" NewRelfrozenXid/NewRelminMxid trackers
 * using heap_tuple_should_freeze when we haven't forced page-level freezing.
 *
 * NB: Caller should avoid needlessly calling heap_tuple_should_freeze when we
 * have already forced page-level freezing, since that might incur the same
 * SLRU buffer misses that we specifically intended to avoid by freezing.
 */
unsafe fn FreezeMultiXactId(
    multi: MultiXactId,
    t_infomask: uint16,
    cutoffs: *const VacuumCutoffs,
    flags: *mut uint16,
    pagefrz: *mut HeapPageFreeze,
) -> TransactionId {
    pg_func!(FreezeMultiXactId);
    let newxmax: TransactionId;
    /* uninitialized in the C; set by GetMultiXactIdMembers */
    let mut members: *mut MultiXactMember = null_mut();
    let nmembers: c_int;
    let mut need_replace: bool;
    let mut nnewmembers: c_int;
    let newmembers: *mut MultiXactMember;
    let mut has_lockers: bool;
    let mut update_xid: TransactionId;
    let mut update_committed: bool;
    let mut FreezePageRelfrozenXid: TransactionId;

    *flags = 0;

    /* We should only be called in Multis */
    Assert!((t_infomask as c_int & HEAP_XMAX_IS_MULTI) != 0);

    if !MultiXactIdIsValid(multi) || HEAP_LOCKED_UPGRADED(t_infomask) {
        *flags = (*flags as c_int | FRM_INVALIDATE_XMAX) as uint16;
        (*pagefrz).freeze_required = true;
        return InvalidTransactionId;
    } else if MultiXactIdPrecedes(multi, (*cutoffs).relminmxid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg_internal!(
                "found multixact %u from before relminmxid %u",
                multi,
                (*cutoffs).relminmxid
            )
        );
    } else if MultiXactIdPrecedes(multi, (*cutoffs).OldestMxact) {
        let update_xact: TransactionId;

        /*
         * This old multi cannot possibly have members still running, but
         * verify just in case.  If it was a locker only, it can be removed
         * without any further consideration; but if it contained an update,
         * we might need to preserve it.
         */
        if MultiXactIdIsRunning(multi, HEAP_XMAX_IS_LOCKED_ONLY(t_infomask)) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg_internal!(
                    "multixact %u from before multi freeze cutoff %u found to be still running",
                    multi,
                    (*cutoffs).OldestMxact
                )
            );
        }

        if HEAP_XMAX_IS_LOCKED_ONLY(t_infomask) {
            *flags = (*flags as c_int | FRM_INVALIDATE_XMAX) as uint16;
            (*pagefrz).freeze_required = true;
            return InvalidTransactionId;
        }

        /* replace multi with single XID for its updater? */
        update_xact = MultiXactIdGetUpdateXid(multi, t_infomask);
        if TransactionIdPrecedes(update_xact, (*cutoffs).relfrozenxid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg_internal!(
                    "multixact %u contains update XID %u from before relfrozenxid %u",
                    multi,
                    update_xact,
                    (*cutoffs).relfrozenxid
                )
            );
        } else if TransactionIdPrecedes(update_xact, (*cutoffs).OldestXmin) {
            /*
             * Updater XID has to have aborted (otherwise the tuple would have
             * been pruned away instead, since updater XID is < OldestXmin).
             * Just remove xmax.
             */
            if TransactionIdDidCommit(update_xact) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATA_CORRUPTED),
                    errmsg_internal!(
                        "multixact %u contains committed update XID %u from before removable cutoff %u",
                        multi,
                        update_xact,
                        (*cutoffs).OldestXmin
                    )
                );
            }
            *flags = (*flags as c_int | FRM_INVALIDATE_XMAX) as uint16;
            (*pagefrz).freeze_required = true;
            return InvalidTransactionId;
        }

        /* Have to keep updater XID as new xmax */
        *flags = (*flags as c_int | FRM_RETURN_IS_XID) as uint16;
        (*pagefrz).freeze_required = true;
        return update_xact;
    }

    /*
     * Some member(s) of this Multi may be below FreezeLimit xid cutoff, so we
     * need to walk the whole members array to figure out what to do, if
     * anything.
     */
    nmembers = GetMultiXactIdMembers(
        multi,
        &raw mut members,
        false,
        HEAP_XMAX_IS_LOCKED_ONLY(t_infomask),
    );
    if nmembers <= 0 {
        /* Nothing worth keeping */
        *flags = (*flags as c_int | FRM_INVALIDATE_XMAX) as uint16;
        (*pagefrz).freeze_required = true;
        return InvalidTransactionId;
    }

    /*
     * The FRM_NOOP case is the only case where we might need to ratchet back
     * FreezePageRelfrozenXid or FreezePageRelminMxid.  It is also the only
     * case where our caller might ratchet back its NoFreezePageRelfrozenXid
     * or NoFreezePageRelminMxid "no freeze" trackers to deal with a multi.
     * FRM_NOOP handling should result in the NewRelfrozenXid/NewRelminMxid
     * trackers managed by VACUUM being ratcheting back by xmax to the degree
     * required to make it safe to leave xmax undisturbed, independent of
     * whether or not page freezing is triggered somewhere else.
     *
     * Our policy is to force freezing in every case other than FRM_NOOP,
     * which obviates the need to maintain either set of trackers, anywhere.
     * Every other case will reliably execute a freeze plan for xmax that
     * either replaces xmax with an XID/MXID >= OldestXmin/OldestMxact, or
     * sets xmax to an InvalidTransactionId XID, rendering xmax fully frozen.
     * (VACUUM's NewRelfrozenXid/NewRelminMxid trackers are initialized with
     * OldestXmin/OldestMxact, so later values never need to be tracked here.)
     */
    need_replace = false;
    FreezePageRelfrozenXid = (*pagefrz).FreezePageRelfrozenXid;
    {
        let mut i: c_int = 0;
        while i < nmembers {
            let xid: TransactionId = (*members.add(i as usize)).xid;

            Assert!(!TransactionIdPrecedes(xid, (*cutoffs).relfrozenxid));

            if TransactionIdPrecedes(xid, (*cutoffs).FreezeLimit) {
                /* Can't violate the FreezeLimit postcondition */
                need_replace = true;
                break;
            }
            if TransactionIdPrecedes(xid, FreezePageRelfrozenXid) {
                FreezePageRelfrozenXid = xid;
            }
            i += 1;
        }
    }

    /* Can't violate the MultiXactCutoff postcondition, either */
    if !need_replace {
        need_replace = MultiXactIdPrecedes(multi, (*cutoffs).MultiXactCutoff);
    }

    if !need_replace {
        /*
         * vacuumlazy.c might ratchet back NewRelminMxid, NewRelfrozenXid, or
         * both together to make it safe to retain this particular multi after
         * freezing its page
         */
        *flags = (*flags as c_int | FRM_NOOP) as uint16;
        (*pagefrz).FreezePageRelfrozenXid = FreezePageRelfrozenXid;
        if MultiXactIdPrecedes(multi, (*pagefrz).FreezePageRelminMxid) {
            (*pagefrz).FreezePageRelminMxid = multi;
        }
        pfree(members as *mut c_void);
        return multi;
    }

    /*
     * Do a more thorough second pass over the multi to figure out which
     * member XIDs actually need to be kept.  Checking the precise status of
     * individual members might even show that we don't need to keep anything.
     * That is quite possible even though the Multi must be >= OldestMxact,
     * since our second pass only keeps member XIDs when it's truly necessary;
     * even member XIDs >= OldestXmin often won't be kept by second pass.
     */
    nnewmembers = 0;
    newmembers = palloc_array::<MultiXactMember>(nmembers as Size);
    has_lockers = false;
    update_xid = InvalidTransactionId;
    update_committed = false;

    /*
     * Determine whether to keep each member xid, or to ignore it instead
     */
    {
        let mut i: c_int = 0;
        while i < nmembers {
            let xid: TransactionId = (*members.add(i as usize)).xid;
            let mstatus: MultiXactStatus = (*members.add(i as usize)).status;

            Assert!(!TransactionIdPrecedes(xid, (*cutoffs).relfrozenxid));

            if !ISUPDATE_from_mxstatus(mstatus) {
                /*
                 * Locker XID (not updater XID).  We only keep lockers that are
                 * still running.
                 */
                if TransactionIdIsCurrentTransactionId(xid) || TransactionIdIsInProgress(xid) {
                    if TransactionIdPrecedes(xid, (*cutoffs).OldestXmin) {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATA_CORRUPTED),
                            errmsg_internal!(
                                "multixact %u contains running locker XID %u from before removable cutoff %u",
                                multi,
                                xid,
                                (*cutoffs).OldestXmin
                            )
                        );
                    }
                    *newmembers.add(nnewmembers as usize) = *members.add(i as usize);
                    nnewmembers += 1;
                    has_lockers = true;
                }

                i += 1;
                continue;
            }

            /*
             * Updater XID (not locker XID).  Should we keep it?
             *
             * Since the tuple wasn't totally removed when vacuum pruned, the
             * update Xid cannot possibly be older than OldestXmin cutoff unless
             * the updater XID aborted.  If the updater transaction is known
             * aborted or crashed then it's okay to ignore it, otherwise not.
             *
             * In any case the Multi should never contain two updaters, whatever
             * their individual commit status.  Check for that first, in passing.
             */
            if TransactionIdIsValid(update_xid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATA_CORRUPTED),
                    errmsg_internal!("multixact %u has two or more updating members", multi),
                    errdetail_internal!(
                        "First updater XID=%u second updater XID=%u.",
                        update_xid,
                        xid
                    )
                );
            }

            /*
             * As with all tuple visibility routines, it's critical to test
             * TransactionIdIsInProgress before TransactionIdDidCommit, because of
             * race conditions explained in detail in heapam_visibility.c.
             */
            if TransactionIdIsCurrentTransactionId(xid) || TransactionIdIsInProgress(xid) {
                update_xid = xid;
            } else if TransactionIdDidCommit(xid) {
                /*
                 * The transaction committed, so we can tell caller to set
                 * HEAP_XMAX_COMMITTED.  (We can only do this because we know the
                 * transaction is not running.)
                 */
                update_committed = true;
                update_xid = xid;
            } else {
                /*
                 * Not in progress, not committed -- must be aborted or crashed;
                 * we can ignore it.
                 */
                i += 1;
                continue;
            }

            /*
             * We determined that updater must be kept -- add it to pending new
             * members list
             */
            if TransactionIdPrecedes(xid, (*cutoffs).OldestXmin) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATA_CORRUPTED),
                    errmsg_internal!(
                        "multixact %u contains committed update XID %u from before removable cutoff %u",
                        multi,
                        xid,
                        (*cutoffs).OldestXmin
                    )
                );
            }
            *newmembers.add(nnewmembers as usize) = *members.add(i as usize);
            nnewmembers += 1;
            i += 1;
        }
    }

    pfree(members as *mut c_void);

    /*
     * Determine what to do with caller's multi based on information gathered
     * during our second pass
     */
    if nnewmembers == 0 {
        /* Nothing worth keeping */
        *flags = (*flags as c_int | FRM_INVALIDATE_XMAX) as uint16;
        newxmax = InvalidTransactionId;
    } else if TransactionIdIsValid(update_xid) && !has_lockers {
        /*
         * If there's a single member and it's an update, pass it back alone
         * without creating a new Multi.  (XXX we could do this when there's a
         * single remaining locker, too, but that would complicate the API too
         * much; moreover, the case with the single updater is more
         * interesting, because those are longer-lived.)
         */
        Assert!(nnewmembers == 1);
        *flags = (*flags as c_int | FRM_RETURN_IS_XID) as uint16;
        if update_committed {
            *flags = (*flags as c_int | FRM_MARK_COMMITTED) as uint16;
        }
        newxmax = update_xid;
    } else {
        /*
         * Create a new multixact with the surviving members of the previous
         * one, to set as new Xmax in the tuple
         */
        newxmax = MultiXactIdCreateFromMembers(nnewmembers, newmembers);
        *flags = (*flags as c_int | FRM_RETURN_IS_MULTI) as uint16;
    }

    pfree(newmembers as *mut c_void);

    (*pagefrz).freeze_required = true;
    newxmax
}

/*
 * heap_prepare_freeze_tuple
 *
 * Check to see whether any of the XID fields of a tuple (xmin, xmax, xvac)
 * are older than the OldestXmin and/or OldestMxact freeze cutoffs.  If so,
 * setup enough state (in the *frz output argument) to enable caller to
 * process this tuple as part of freezing its page, and return true.  Return
 * false if nothing can be changed about the tuple right now.
 *
 * FreezePageConflictXid is advanced only for xmin/xvac freezing, not for xmax
 * changes. We only remove xmax state here when it is lock-only, or when the
 * updater XID (including an updater member of a MultiXact) must be aborted;
 * otherwise, the tuple would already be removable. Neither case affects
 * visibility on a standby.
 *
 * Also sets *totally_frozen to true if the tuple will be totally frozen once
 * caller executes returned freeze plan (or if the tuple was already totally
 * frozen by an earlier VACUUM).  This indicates that there are no remaining
 * XIDs or MultiXactIds that will need to be processed by a future VACUUM.
 *
 * VACUUM caller must assemble HeapTupleFreeze freeze plan entries for every
 * tuple that we returned true for, and then execute freezing.  Caller must
 * initialize pagefrz fields for page as a whole before first call here for
 * each heap page.
 *
 * VACUUM caller decides on whether or not to freeze the page as a whole.
 * We'll often prepare freeze plans for a page that caller just discards.
 * However, VACUUM doesn't always get to make a choice; it must freeze when
 * pagefrz.freeze_required is set, to ensure that any XIDs < FreezeLimit (and
 * MXIDs < MultiXactCutoff) can never be left behind.  We help to make sure
 * that VACUUM always follows that rule.
 *
 * We sometimes force freezing of xmax MultiXactId values long before it is
 * strictly necessary to do so just to ensure the FreezeLimit postcondition.
 * It's worth processing MultiXactIds proactively when it is cheap to do so,
 * and it's convenient to make that happen by piggy-backing it on the "force
 * freezing" mechanism.  Conversely, we sometimes delay freezing MultiXactIds
 * because it is expensive right now (though only when it's still possible to
 * do so without violating the FreezeLimit/MultiXactCutoff postcondition).
 *
 * It is assumed that the caller has checked the tuple with
 * HeapTupleSatisfiesVacuum() and determined that it is not HEAPTUPLE_DEAD
 * (else we should be removing the tuple, not freezing it).
 *
 * NB: This function has side effects: it might allocate a new MultiXactId.
 * It will be set as tuple's new xmax when our *frz output is processed within
 * heap_execute_freeze_tuple later on.  If the tuple is in a shared buffer
 * then caller had better have an exclusive lock on it already.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_prepare_freeze_tuple(
    tuple: HeapTupleHeader,
    cutoffs: *const VacuumCutoffs,
    pagefrz: *mut HeapPageFreeze,
    frz: *mut HeapTupleFreeze,
    totally_frozen: *mut bool,
) -> bool {
    pg_func!(heap_prepare_freeze_tuple);
    let mut xmin_already_frozen: bool = false;
    let mut xmax_already_frozen: bool = false;
    let mut freeze_xmin: bool = false;
    let mut replace_xvac: bool = false;
    let mut replace_xmax: bool = false;
    let mut freeze_xmax: bool = false;
    let mut xid: TransactionId;

    (*frz).xmax = HeapTupleHeaderGetRawXmax(tuple);
    (*frz).t_infomask2 = (*tuple).t_infomask2;
    (*frz).t_infomask = (*tuple).t_infomask;
    (*frz).frzflags = 0;
    (*frz).checkflags = 0;

    /*
     * Process xmin, while keeping track of whether it's already frozen, or
     * will become frozen iff our freeze plan is executed by caller (could be
     * neither).
     */
    xid = HeapTupleHeaderGetXmin(tuple);
    if !TransactionIdIsNormal(xid) {
        xmin_already_frozen = true;
    } else {
        if TransactionIdPrecedes(xid, (*cutoffs).relfrozenxid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg_internal!(
                    "found xmin %u from before relfrozenxid %u",
                    xid,
                    (*cutoffs).relfrozenxid
                )
            );
        }

        /* Will set freeze_xmin flags in freeze plan below */
        freeze_xmin = TransactionIdPrecedes(xid, (*cutoffs).OldestXmin);

        /* Verify that xmin committed if and when freeze plan is executed */
        if freeze_xmin {
            (*frz).checkflags =
                ((*frz).checkflags as c_int | HEAP_FREEZE_CHECK_XMIN_COMMITTED) as uint8;
            if TransactionIdFollows(xid, (*pagefrz).FreezePageConflictXid) {
                (*pagefrz).FreezePageConflictXid = xid;
            }
        }
    }

    /*
     * Old-style VACUUM FULL is gone, but we have to process xvac for as long
     * as we support having MOVED_OFF/MOVED_IN tuples in the database
     */
    xid = HeapTupleHeaderGetXvac(tuple);
    if TransactionIdIsNormal(xid) {
        Assert!(TransactionIdPrecedesOrEquals((*cutoffs).relfrozenxid, xid));
        Assert!(TransactionIdPrecedes(xid, (*cutoffs).OldestXmin));

        /*
         * For Xvac, we always freeze proactively.  This allows totally_frozen
         * tracking to ignore xvac.
         */
        /* replace_xvac = pagefrz->freeze_required = true; */
        (*pagefrz).freeze_required = true;
        replace_xvac = true;

        if TransactionIdFollows(xid, (*pagefrz).FreezePageConflictXid) {
            (*pagefrz).FreezePageConflictXid = xid;
        }

        /* Will set replace_xvac flags in freeze plan below */
    }

    /* Now process xmax */
    xid = (*frz).xmax;
    if ((*tuple).t_infomask as c_int & HEAP_XMAX_IS_MULTI) != 0 {
        /* Raw xmax is a MultiXactId */
        let newxmax: TransactionId;
        /* uninitialized in the C; set by FreezeMultiXactId */
        let mut flags: uint16 = 0;

        /*
         * We will either remove xmax completely (in the "freeze_xmax" path),
         * process xmax by replacing it (in the "replace_xmax" path), or
         * perform no-op xmax processing.  The only constraint is that the
         * FreezeLimit/MultiXactCutoff postcondition must never be violated.
         */
        newxmax = FreezeMultiXactId(xid, (*tuple).t_infomask, cutoffs, &raw mut flags, pagefrz);

        if (flags as c_int & FRM_NOOP) != 0 {
            /*
             * xmax is a MultiXactId, and nothing about it changes for now.
             * This is the only case where 'freeze_required' won't have been
             * set for us by FreezeMultiXactId, as well as the only case where
             * neither freeze_xmax nor replace_xmax are set (given a multi).
             *
             * This is a no-op, but the call to FreezeMultiXactId might have
             * ratcheted back NewRelfrozenXid and/or NewRelminMxid trackers
             * for us (the "freeze page" variants, specifically).  That'll
             * make it safe for our caller to freeze the page later on, while
             * leaving this particular xmax undisturbed.
             *
             * FreezeMultiXactId is _not_ responsible for the "no freeze"
             * NewRelfrozenXid/NewRelminMxid trackers, though -- that's our
             * job.  A call to heap_tuple_should_freeze for this same tuple
             * will take place below if 'freeze_required' isn't set already.
             * (This repeats work from FreezeMultiXactId, but allows "no
             * freeze" tracker maintenance to happen in only one place.)
             */
            Assert!(!MultiXactIdPrecedes(newxmax, (*cutoffs).MultiXactCutoff));
            Assert!(MultiXactIdIsValid(newxmax) && xid == newxmax);
        } else if (flags as c_int & FRM_RETURN_IS_XID) != 0 {
            /*
             * xmax will become an updater Xid (original MultiXact's updater
             * member Xid will be carried forward as a simple Xid in Xmax).
             */
            Assert!(!TransactionIdPrecedes(newxmax, (*cutoffs).OldestXmin));

            /*
             * NB -- some of these transformations are only valid because we
             * know the return Xid is a tuple updater (i.e. not merely a
             * locker.) Also note that the only reason we don't explicitly
             * worry about HEAP_KEYS_UPDATED is because it lives in
             * t_infomask2 rather than t_infomask.
             */
            (*frz).t_infomask = ((*frz).t_infomask as c_int & !HEAP_XMAX_BITS) as uint16;
            (*frz).xmax = newxmax;
            if (flags as c_int & FRM_MARK_COMMITTED) != 0 {
                (*frz).t_infomask = ((*frz).t_infomask as c_int | HEAP_XMAX_COMMITTED) as uint16;
            }
            replace_xmax = true;
        } else if (flags as c_int & FRM_RETURN_IS_MULTI) != 0 {
            /* uninitialized in the C; set by GetMultiXactIdHintBits */
            let mut newbits: uint16 = 0;
            /* uninitialized in the C; set by GetMultiXactIdHintBits */
            let mut newbits2: uint16 = 0;

            /*
             * xmax is an old MultiXactId that we have to replace with a new
             * MultiXactId, to carry forward two or more original member XIDs.
             */
            Assert!(!MultiXactIdPrecedes(newxmax, (*cutoffs).OldestMxact));

            /*
             * We can't use GetMultiXactIdHintBits directly on the new multi
             * here; that routine initializes the masks to all zeroes, which
             * would lose other bits we need.  Doing it this way ensures all
             * unrelated bits remain untouched.
             */
            (*frz).t_infomask = ((*frz).t_infomask as c_int & !HEAP_XMAX_BITS) as uint16;
            (*frz).t_infomask2 = ((*frz).t_infomask2 as c_int & !HEAP_KEYS_UPDATED) as uint16;
            GetMultiXactIdHintBits(newxmax, &raw mut newbits, &raw mut newbits2);
            (*frz).t_infomask |= newbits;
            (*frz).t_infomask2 |= newbits2;
            (*frz).xmax = newxmax;
            replace_xmax = true;
        } else {
            /*
             * Freeze plan for tuple "freezes xmax" in the strictest sense:
             * it'll leave nothing in xmax (neither an Xid nor a MultiXactId).
             */
            Assert!((flags as c_int & FRM_INVALIDATE_XMAX) != 0);
            Assert!(!TransactionIdIsValid(newxmax));

            /* Will set freeze_xmax flags in freeze plan below */
            freeze_xmax = true;
        }

        /* MultiXactId processing forces freezing (barring FRM_NOOP case) */
        Assert!((*pagefrz).freeze_required || (!freeze_xmax && !replace_xmax));
    } else if TransactionIdIsNormal(xid) {
        /* Raw xmax is normal XID */
        if TransactionIdPrecedes(xid, (*cutoffs).relfrozenxid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg_internal!(
                    "found xmax %u from before relfrozenxid %u",
                    xid,
                    (*cutoffs).relfrozenxid
                )
            );
        }

        /* Will set freeze_xmax flags in freeze plan below */
        freeze_xmax = TransactionIdPrecedes(xid, (*cutoffs).OldestXmin);

        /*
         * Verify that xmax aborted if and when freeze plan is executed,
         * provided it's from an update. (A lock-only xmax can be removed
         * independent of this, since the lock is released at xact end.)
         */
        if freeze_xmax && !HEAP_XMAX_IS_LOCKED_ONLY((*tuple).t_infomask) {
            (*frz).checkflags =
                ((*frz).checkflags as c_int | HEAP_FREEZE_CHECK_XMAX_ABORTED) as uint8;
        }
    } else if !TransactionIdIsValid(xid) {
        /* Raw xmax is InvalidTransactionId XID */
        Assert!(((*tuple).t_infomask as c_int & HEAP_XMAX_IS_MULTI) == 0);
        xmax_already_frozen = true;
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg_internal!(
                "found raw xmax %u (infomask 0x%04x) not invalid and not multi",
                xid,
                (*tuple).t_infomask as c_uint
            )
        );
    }

    if freeze_xmin {
        Assert!(!xmin_already_frozen);

        (*frz).t_infomask = ((*frz).t_infomask as c_int | HEAP_XMIN_FROZEN) as uint16;
    }
    if replace_xvac {
        /*
         * If a MOVED_OFF tuple is not dead, the xvac transaction must have
         * failed; whereas a non-dead MOVED_IN tuple must mean the xvac
         * transaction succeeded.
         */
        Assert!((*pagefrz).freeze_required);
        if ((*tuple).t_infomask as c_int & HEAP_MOVED_OFF) != 0 {
            (*frz).frzflags = ((*frz).frzflags as c_int | XLH_INVALID_XVAC) as uint8;
        } else {
            (*frz).frzflags = ((*frz).frzflags as c_int | XLH_FREEZE_XVAC) as uint8;
        }
    }
    if replace_xmax {
        Assert!(!xmax_already_frozen && !freeze_xmax);
        Assert!((*pagefrz).freeze_required);

        /* Already set replace_xmax flags in freeze plan earlier */
    }
    if freeze_xmax {
        Assert!(!xmax_already_frozen && !replace_xmax);

        (*frz).xmax = InvalidTransactionId;

        /*
         * The tuple might be marked either XMAX_INVALID or XMAX_COMMITTED +
         * LOCKED.  Normalize to INVALID just to be sure no one gets confused.
         * Also get rid of the HEAP_KEYS_UPDATED bit.
         */
        (*frz).t_infomask = ((*frz).t_infomask as c_int & !HEAP_XMAX_BITS) as uint16;
        (*frz).t_infomask = ((*frz).t_infomask as c_int | HEAP_XMAX_INVALID) as uint16;
        (*frz).t_infomask2 = ((*frz).t_infomask2 as c_int & !HEAP_HOT_UPDATED) as uint16;
        (*frz).t_infomask2 = ((*frz).t_infomask2 as c_int & !HEAP_KEYS_UPDATED) as uint16;
    }

    /*
     * Determine if this tuple is already totally frozen, or will become
     * totally frozen (provided caller executes freeze plans for the page)
     */
    *totally_frozen = (freeze_xmin || xmin_already_frozen) && (freeze_xmax || xmax_already_frozen);

    if !(*pagefrz).freeze_required && !(xmin_already_frozen && xmax_already_frozen) {
        /*
         * So far no previous tuple from the page made freezing mandatory.
         * Does this tuple force caller to freeze the entire page?
         */
        (*pagefrz).freeze_required = heap_tuple_should_freeze(
            tuple,
            cutoffs,
            &raw mut (*pagefrz).NoFreezePageRelfrozenXid,
            &raw mut (*pagefrz).NoFreezePageRelminMxid,
        );
    }

    /* Tell caller if this tuple has a usable freeze plan set in *frz */
    freeze_xmin || replace_xvac || replace_xmax || freeze_xmax
}

/*
 * Perform xmin/xmax XID status sanity checks before actually executing freeze
 * plans.
 *
 * heap_prepare_freeze_tuple doesn't perform these checks directly because
 * pg_xact lookups are relatively expensive.  They shouldn't be repeated by
 * successive VACUUMs that each decide against freezing the same page.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_pre_freeze_checks(
    buffer: Buffer,
    tuples: *mut HeapTupleFreeze,
    ntuples: c_int,
) {
    pg_func!(heap_pre_freeze_checks);
    let page: Page = BufferGetPage(buffer);

    let mut i: c_int = 0;
    while i < ntuples {
        let frz: *mut HeapTupleFreeze = tuples.wrapping_add(i as usize);
        let itemid: ItemId = PageGetItemId(page, (*frz).offset);
        let htup: HeapTupleHeader;

        htup = PageGetItem(page, itemid) as HeapTupleHeader;

        /* Deliberately avoid relying on tuple hint bits here */
        if ((*frz).checkflags as c_int & HEAP_FREEZE_CHECK_XMIN_COMMITTED) != 0 {
            let xmin: TransactionId = HeapTupleHeaderGetRawXmin(htup);

            Assert!(!HeapTupleHeaderXminFrozen(htup));
            if unlikely(!TransactionIdDidCommit(xmin)) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATA_CORRUPTED),
                    errmsg_internal!("uncommitted xmin %u needs to be frozen", xmin)
                );
            }
        }

        /*
         * TransactionIdDidAbort won't work reliably in the presence of XIDs
         * left behind by transactions that were in progress during a crash,
         * so we can only check that xmax didn't commit
         */
        if ((*frz).checkflags as c_int & HEAP_FREEZE_CHECK_XMAX_ABORTED) != 0 {
            let xmax: TransactionId = HeapTupleHeaderGetRawXmax(htup);

            Assert!(TransactionIdIsNormal(xmax));
            if unlikely(TransactionIdDidCommit(xmax)) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATA_CORRUPTED),
                    errmsg_internal!("cannot freeze committed xmax %u", xmax)
                );
            }
        }
        i += 1;
    }
}

/*
 * Helper which executes freezing of one or more heap tuples on a page on
 * behalf of caller.  Caller passes an array of tuple plans from
 * heap_prepare_freeze_tuple.  Caller must set 'offset' in each plan for us.
 * Must be called in a critical section that also marks the buffer dirty and,
 * if needed, emits WAL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_freeze_prepared_tuples(
    buffer: Buffer,
    tuples: *mut HeapTupleFreeze,
    ntuples: c_int,
) {
    let page: Page = BufferGetPage(buffer);

    let mut i: c_int = 0;
    while i < ntuples {
        let frz: *mut HeapTupleFreeze = tuples.wrapping_add(i as usize);
        let itemid: ItemId = PageGetItemId(page, (*frz).offset);
        let htup: HeapTupleHeader;

        htup = PageGetItem(page, itemid) as HeapTupleHeader;
        heap_execute_freeze_tuple(htup, frz);
        i += 1;
    }
}

/*
 * heap_freeze_tuple
 *		Freeze tuple in place, without WAL logging.
 *
 * Useful for callers like CLUSTER that perform their own WAL logging.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_freeze_tuple(
    tuple: HeapTupleHeader,
    relfrozenxid: TransactionId,
    relminmxid: TransactionId,
    FreezeLimit: TransactionId,
    MultiXactCutoff: TransactionId,
) -> bool {
    /* uninitialized in the C; filled by heap_prepare_freeze_tuple */
    let mut frz: MaybeUninit<HeapTupleFreeze> = MaybeUninit::uninit();
    let do_freeze: bool;
    /* uninitialized in the C; set by heap_prepare_freeze_tuple */
    let mut totally_frozen: bool = false;
    /* uninitialized in the C; every field is assigned below */
    let mut cutoffs: VacuumCutoffs = zeroed();
    /* uninitialized in the C; every field is assigned below */
    let mut pagefrz: HeapPageFreeze = zeroed();

    cutoffs.relfrozenxid = relfrozenxid;
    cutoffs.relminmxid = relminmxid;
    cutoffs.OldestXmin = FreezeLimit;
    cutoffs.OldestMxact = MultiXactCutoff;
    cutoffs.FreezeLimit = FreezeLimit;
    cutoffs.MultiXactCutoff = MultiXactCutoff;

    pagefrz.freeze_required = true;
    pagefrz.FreezePageRelfrozenXid = FreezeLimit;
    pagefrz.FreezePageRelminMxid = MultiXactCutoff;
    pagefrz.FreezePageConflictXid = InvalidTransactionId;
    pagefrz.NoFreezePageRelfrozenXid = FreezeLimit;
    pagefrz.NoFreezePageRelminMxid = MultiXactCutoff;

    do_freeze = heap_prepare_freeze_tuple(
        tuple,
        &raw const cutoffs,
        &raw mut pagefrz,
        frz.as_mut_ptr(),
        &raw mut totally_frozen,
    );

    /*
     * Note that because this is not a WAL-logged operation, we don't need to
     * fill in the offset in the freeze record.
     */

    if do_freeze {
        heap_execute_freeze_tuple(tuple, frz.as_mut_ptr());
    }
    do_freeze
}

/*
 * For a given MultiXactId, return the hint bits that should be set in the
 * tuple's infomask.
 *
 * Normally this should be called for a multixact that was just created, and
 * so is on our local cache, so the GetMembers call is fast.
 */
unsafe fn GetMultiXactIdHintBits(
    multi: MultiXactId,
    new_infomask: *mut uint16,
    new_infomask2: *mut uint16,
) {
    let nmembers: c_int;
    /* uninitialized in the C; set by GetMultiXactIdMembers */
    let mut members: *mut MultiXactMember = null_mut();
    let mut i: c_int;
    let mut bits: uint16 = HEAP_XMAX_IS_MULTI as uint16;
    let mut bits2: uint16 = 0;
    let mut has_update: bool = false;
    let mut strongest: LockTupleMode = LockTupleKeyShare;

    /*
     * We only use this in multis we just created, so they cannot be values
     * pre-pg_upgrade.
     */
    nmembers = GetMultiXactIdMembers(multi, &raw mut members, false, false);

    i = 0;
    while i < nmembers {
        let mode: LockTupleMode;

        /*
         * Remember the strongest lock mode held by any member of the
         * multixact.
         */
        mode = TUPLOCK_from_mxstatus((*members.add(i as usize)).status) as LockTupleMode;
        if mode > strongest {
            strongest = mode;
        }

        /* See what other bits we need */
        match (*members.add(i as usize)).status {
            MultiXactStatusForKeyShare
            | MultiXactStatusForShare
            | MultiXactStatusForNoKeyUpdate => {}

            MultiXactStatusForUpdate => {
                bits2 = (bits2 as c_int | HEAP_KEYS_UPDATED) as uint16;
            }

            MultiXactStatusNoKeyUpdate => {
                has_update = true;
            }

            MultiXactStatusUpdate => {
                bits2 = (bits2 as c_int | HEAP_KEYS_UPDATED) as uint16;
                has_update = true;
            }

            /* no default in the C */
            _ => {}
        }
        i += 1;
    }

    if strongest == LockTupleExclusive || strongest == LockTupleNoKeyExclusive {
        bits = (bits as c_int | HEAP_XMAX_EXCL_LOCK) as uint16;
    } else if strongest == LockTupleShare {
        bits = (bits as c_int | HEAP_XMAX_SHR_LOCK) as uint16;
    } else if strongest == LockTupleKeyShare {
        bits = (bits as c_int | HEAP_XMAX_KEYSHR_LOCK) as uint16;
    }

    if !has_update {
        bits = (bits as c_int | HEAP_XMAX_LOCK_ONLY) as uint16;
    }

    if nmembers > 0 {
        pfree(members as *mut c_void);
    }

    *new_infomask = bits;
    *new_infomask2 = bits2;
}

/*
 * MultiXactIdGetUpdateXid
 *
 * Given a multixact Xmax and corresponding infomask, which does not have the
 * HEAP_XMAX_LOCK_ONLY bit set, obtain and return the Xid of the updating
 * transaction.
 *
 * Caller is expected to check the status of the updating transaction, if
 * necessary.
 */
unsafe fn MultiXactIdGetUpdateXid(xmax: TransactionId, t_infomask: uint16) -> TransactionId {
    let mut update_xact: TransactionId = InvalidTransactionId;
    /* uninitialized in the C; set by GetMultiXactIdMembers */
    let mut members: *mut MultiXactMember = null_mut();
    let nmembers: c_int;

    Assert!((t_infomask as c_int & HEAP_XMAX_LOCK_ONLY) == 0);
    Assert!((t_infomask as c_int & HEAP_XMAX_IS_MULTI) != 0);

    /*
     * Since we know the LOCK_ONLY bit is not set, this cannot be a multi from
     * pre-pg_upgrade.
     */
    nmembers = GetMultiXactIdMembers(xmax, &raw mut members, false, false);

    if nmembers > 0 {
        let mut i: c_int;

        i = 0;
        while i < nmembers {
            /* Ignore lockers */
            if !ISUPDATE_from_mxstatus((*members.add(i as usize)).status) {
                i += 1;
                continue;
            }

            /* there can be at most one updater */
            Assert!(update_xact == InvalidTransactionId);
            update_xact = (*members.add(i as usize)).xid;
            /* #ifndef USE_ASSERT_CHECKING */
            if !ASSERT_CHECKING {
                /*
                 * in an assert-enabled build, walk the whole array to ensure
                 * there's no other updater.
                 */
                break;
            }
            /* #endif */
            i += 1;
        }

        pfree(members as *mut c_void);
    }

    update_xact
}

/*
 * HeapTupleGetUpdateXid
 *		As above, but use a HeapTupleHeader
 *
 * See also HeapTupleHeaderGetUpdateXid, which can be used without previously
 * checking the hint bits.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HeapTupleGetUpdateXid(tup: *const HeapTupleHeaderData) -> TransactionId {
    MultiXactIdGetUpdateXid(HeapTupleHeaderGetRawXmax(tup), (*tup).t_infomask)
}

/*
 * Does the given multixact conflict with the current transaction grabbing a
 * tuple lock of the given strength?
 *
 * The passed infomask pairs up with the given multixact in the tuple header.
 *
 * If current_is_member is not NULL, it is set to 'true' if the current
 * transaction is a member of the given multixact.
 */
unsafe fn DoesMultiXactIdConflict(
    multi: MultiXactId,
    infomask: uint16,
    lockmode: LockTupleMode,
    current_is_member: *mut bool,
) -> bool {
    let nmembers: c_int;
    /* uninitialized in the C; set by GetMultiXactIdMembers */
    let mut members: *mut MultiXactMember = null_mut();
    let mut result: bool = false;
    let wanted: LOCKMODE = (*tupleLockExtraInfo.as_ptr().wrapping_add(lockmode as usize)).hwlock;

    if HEAP_LOCKED_UPGRADED(infomask) {
        return false;
    }

    nmembers = GetMultiXactIdMembers(
        multi,
        &raw mut members,
        false,
        HEAP_XMAX_IS_LOCKED_ONLY(infomask),
    );
    if nmembers >= 0 {
        let mut i: c_int;

        i = 0;
        while i < nmembers {
            let memxid: TransactionId;
            let memlockmode: LOCKMODE;

            if result && (current_is_member.is_null() || *current_is_member) {
                break;
            }

            memlockmode = LOCKMODE_from_mxstatus((*members.add(i as usize)).status);

            /* ignore members from current xact (but track their presence) */
            memxid = (*members.add(i as usize)).xid;
            if TransactionIdIsCurrentTransactionId(memxid) {
                if !current_is_member.is_null() {
                    *current_is_member = true;
                }
                i += 1;
                continue;
            } else if result {
                i += 1;
                continue;
            }

            /* ignore members that don't conflict with the lock we want */
            if !DoLockModesConflict(memlockmode, wanted) {
                i += 1;
                continue;
            }

            if ISUPDATE_from_mxstatus((*members.add(i as usize)).status) {
                /* ignore aborted (or crashed) updaters */
                if !TransactionIdIsInProgress(memxid) && !TransactionIdDidCommit(memxid) {
                    i += 1;
                    continue;
                }
            } else {
                /* ignore lockers-only that are no longer in progress */
                if !TransactionIdIsInProgress(memxid) {
                    i += 1;
                    continue;
                }
            }

            /*
             * Whatever remains are either live lockers that conflict with our
             * wanted lock, and updaters that are not aborted.  Those conflict
             * with what we want.  Set up to return true, but keep going to
             * look for the current transaction among the multixact members,
             * if needed.
             */
            result = true;
            i += 1;
        }
        pfree(members as *mut c_void);
    }

    result
}

/*
 * Do_MultiXactIdWait
 *		Actual implementation for the two functions below.
 *
 * 'multi', 'status' and 'infomask' indicate what to sleep on (the status is
 * needed to ensure we only sleep on conflicting members, and the infomask is
 * used to optimize multixact access in case it's a lock-only multi); 'nowait'
 * indicates whether to use conditional lock acquisition, to allow callers to
 * fail if lock is unavailable.  'rel', 'ctid' and 'oper' are used to set up
 * context information for error messages.  'remaining', if not NULL, receives
 * the number of members that are still running, including any (non-aborted)
 * subtransactions of our own transaction.  'logLockFailure' indicates whether
 * to log details when a lock acquisition fails with 'nowait' enabled.
 *
 * We do this by sleeping on each member using XactLockTableWait.  Any
 * members that belong to the current backend are *not* waited for, however;
 * this would not merely be useless but would lead to Assert failure inside
 * XactLockTableWait.  By the time this returns, it is certain that all
 * transactions *of other backends* that were members of the MultiXactId
 * that conflict with the requested status are dead (and no new ones can have
 * been added, since it is not legal to add members to an existing
 * MultiXactId).
 *
 * But by the time we finish sleeping, someone else may have changed the Xmax
 * of the containing tuple, so the caller needs to iterate on us somehow.
 *
 * Note that in case we return false, the number of remaining members is
 * not to be trusted.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn Do_MultiXactIdWait(
    multi: MultiXactId,
    status: MultiXactStatus,
    infomask: uint16,
    nowait: bool,
    rel: Relation,
    ctid: *const ItemPointerData,
    oper: XLTW_Oper,
    remaining: *mut c_int,
    logLockFailure: bool,
) -> bool {
    let mut result: bool = true;
    /* uninitialized in the C; set by GetMultiXactIdMembers */
    let mut members: *mut MultiXactMember = null_mut();
    let nmembers: c_int;
    let mut remain: c_int = 0;

    /* for pre-pg_upgrade tuples, no need to sleep at all */
    nmembers = if HEAP_LOCKED_UPGRADED(infomask) {
        -1
    } else {
        GetMultiXactIdMembers(
            multi,
            &raw mut members,
            false,
            HEAP_XMAX_IS_LOCKED_ONLY(infomask),
        )
    };

    if nmembers >= 0 {
        let mut i: c_int;

        i = 0;
        while i < nmembers {
            let memxid: TransactionId = (*members.add(i as usize)).xid;
            let memstatus: MultiXactStatus = (*members.add(i as usize)).status;

            if TransactionIdIsCurrentTransactionId(memxid) {
                remain += 1;
                i += 1;
                continue;
            }

            if !DoLockModesConflict(
                LOCKMODE_from_mxstatus(memstatus),
                LOCKMODE_from_mxstatus(status),
            ) {
                if !remaining.is_null() && TransactionIdIsInProgress(memxid) {
                    remain += 1;
                }
                i += 1;
                continue;
            }

            /*
             * This member conflicts with our multi, so we have to sleep (or
             * return failure, if asked to avoid waiting.)
             *
             * Note that we don't set up an error context callback ourselves,
             * but instead we pass the info down to XactLockTableWait.  This
             * might seem a bit wasteful because the context is set up and
             * tore down for each member of the multixact, but in reality it
             * should be barely noticeable, and it avoids duplicate code.
             */
            if nowait {
                result = ConditionalXactLockTableWait(memxid, logLockFailure);
                if !result {
                    break;
                }
            } else {
                XactLockTableWait(memxid, rel, ctid, oper);
            }
            i += 1;
        }

        pfree(members as *mut c_void);
    }

    if !remaining.is_null() {
        *remaining = remain;
    }

    result
}

/*
 * MultiXactIdWait
 *		Sleep on a MultiXactId.
 *
 * By the time we finish sleeping, someone else may have changed the Xmax
 * of the containing tuple, so the caller needs to iterate on us somehow.
 *
 * We return (in *remaining, if not NULL) the number of members that are still
 * running, including any (non-aborted) subtransactions of our own transaction.
 */
unsafe fn MultiXactIdWait(
    multi: MultiXactId,
    status: MultiXactStatus,
    infomask: uint16,
    rel: Relation,
    ctid: *const ItemPointerData,
    oper: XLTW_Oper,
    remaining: *mut c_int,
) {
    let _ = Do_MultiXactIdWait(
        multi, status, infomask, false, rel, ctid, oper, remaining, false,
    );
}

/*
 * ConditionalMultiXactIdWait
 *		As above, but only lock if we can get the lock without blocking.
 *
 * By the time we finish sleeping, someone else may have changed the Xmax
 * of the containing tuple, so the caller needs to iterate on us somehow.
 *
 * If the multixact is now all gone, return true.  Returns false if some
 * transactions might still be running.
 *
 * We return (in *remaining, if not NULL) the number of members that are still
 * running, including any (non-aborted) subtransactions of our own transaction.
 */
unsafe fn ConditionalMultiXactIdWait(
    multi: MultiXactId,
    status: MultiXactStatus,
    infomask: uint16,
    rel: Relation,
    remaining: *mut c_int,
    logLockFailure: bool,
) -> bool {
    Do_MultiXactIdWait(
        multi,
        status,
        infomask,
        true,
        rel,
        core::ptr::null(),
        XLTW_None,
        remaining,
        logLockFailure,
    )
}

/*
 * heap_tuple_needs_eventual_freeze
 *
 * Check to see whether any of the XID fields of a tuple (xmin, xmax, xvac)
 * will eventually require freezing (if tuple isn't removed by pruning first).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_tuple_needs_eventual_freeze(tuple: HeapTupleHeader) -> bool {
    let mut xid: TransactionId;

    /*
     * If xmin is a normal transaction ID, this tuple is definitely not
     * frozen.
     */
    xid = HeapTupleHeaderGetXmin(tuple);
    if TransactionIdIsNormal(xid) {
        return true;
    }

    /*
     * If xmax is a valid xact or multixact, this tuple is also not frozen.
     */
    if ((*tuple).t_infomask as c_int & HEAP_XMAX_IS_MULTI) != 0 {
        let multi: MultiXactId;

        multi = HeapTupleHeaderGetRawXmax(tuple);
        if MultiXactIdIsValid(multi) {
            return true;
        }
    } else {
        xid = HeapTupleHeaderGetRawXmax(tuple);
        if TransactionIdIsNormal(xid) {
            return true;
        }
    }

    if ((*tuple).t_infomask as c_int & HEAP_MOVED) != 0 {
        xid = HeapTupleHeaderGetXvac(tuple);
        if TransactionIdIsNormal(xid) {
            return true;
        }
    }

    false
}

/*
 * heap_tuple_should_freeze
 *
 * Return value indicates if heap_prepare_freeze_tuple sibling function would
 * (or should) force freezing of the heap page that contains caller's tuple.
 * Tuple header XIDs/MXIDs < FreezeLimit/MultiXactCutoff trigger freezing.
 * This includes (xmin, xmax, xvac) fields, as well as MultiXact member XIDs.
 *
 * The *NoFreezePageRelfrozenXid and *NoFreezePageRelminMxid input/output
 * arguments help VACUUM track the oldest extant XID/MXID remaining in rel.
 * Our working assumption is that caller won't decide to freeze this tuple.
 * It's up to caller to only ratchet back its own top-level trackers after the
 * point that it fully commits to not freezing the tuple/page in question.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_tuple_should_freeze(
    tuple: HeapTupleHeader,
    cutoffs: *const VacuumCutoffs,
    NoFreezePageRelfrozenXid: *mut TransactionId,
    NoFreezePageRelminMxid: *mut MultiXactId,
) -> bool {
    let mut xid: TransactionId;
    let mut multi: MultiXactId;
    let mut freeze: bool = false;

    /* First deal with xmin */
    xid = HeapTupleHeaderGetXmin(tuple);
    if TransactionIdIsNormal(xid) {
        Assert!(TransactionIdPrecedesOrEquals((*cutoffs).relfrozenxid, xid));
        if TransactionIdPrecedes(xid, *NoFreezePageRelfrozenXid) {
            *NoFreezePageRelfrozenXid = xid;
        }
        if TransactionIdPrecedes(xid, (*cutoffs).FreezeLimit) {
            freeze = true;
        }
    }

    /* Now deal with xmax */
    xid = InvalidTransactionId;
    multi = InvalidMultiXactId;
    if ((*tuple).t_infomask as c_int & HEAP_XMAX_IS_MULTI) != 0 {
        multi = HeapTupleHeaderGetRawXmax(tuple);
    } else {
        xid = HeapTupleHeaderGetRawXmax(tuple);
    }

    if TransactionIdIsNormal(xid) {
        Assert!(TransactionIdPrecedesOrEquals((*cutoffs).relfrozenxid, xid));
        /* xmax is a non-permanent XID */
        if TransactionIdPrecedes(xid, *NoFreezePageRelfrozenXid) {
            *NoFreezePageRelfrozenXid = xid;
        }
        if TransactionIdPrecedes(xid, (*cutoffs).FreezeLimit) {
            freeze = true;
        }
    } else if !MultiXactIdIsValid(multi) {
        /* xmax is a permanent XID or invalid MultiXactId/XID */
    } else if HEAP_LOCKED_UPGRADED((*tuple).t_infomask) {
        /* xmax is a pg_upgrade'd MultiXact, which can't have updater XID */
        if MultiXactIdPrecedes(multi, *NoFreezePageRelminMxid) {
            *NoFreezePageRelminMxid = multi;
        }
        /* heap_prepare_freeze_tuple always freezes pg_upgrade'd xmax */
        freeze = true;
    } else {
        /* xmax is a MultiXactId that may have an updater XID */
        /* uninitialized in the C; set by GetMultiXactIdMembers */
        let mut members: *mut MultiXactMember = null_mut();
        let nmembers: c_int;

        Assert!(MultiXactIdPrecedesOrEquals((*cutoffs).relminmxid, multi));
        if MultiXactIdPrecedes(multi, *NoFreezePageRelminMxid) {
            *NoFreezePageRelminMxid = multi;
        }
        if MultiXactIdPrecedes(multi, (*cutoffs).MultiXactCutoff) {
            freeze = true;
        }

        /* need to check whether any member of the mxact is old */
        nmembers = GetMultiXactIdMembers(
            multi,
            &raw mut members,
            false,
            HEAP_XMAX_IS_LOCKED_ONLY((*tuple).t_infomask),
        );

        let mut i: c_int = 0;
        while i < nmembers {
            xid = (*members.add(i as usize)).xid;
            Assert!(TransactionIdPrecedesOrEquals((*cutoffs).relfrozenxid, xid));
            if TransactionIdPrecedes(xid, *NoFreezePageRelfrozenXid) {
                *NoFreezePageRelfrozenXid = xid;
            }
            if TransactionIdPrecedes(xid, (*cutoffs).FreezeLimit) {
                freeze = true;
            }
            i += 1;
        }
        if nmembers > 0 {
            pfree(members as *mut c_void);
        }
    }

    if ((*tuple).t_infomask as c_int & HEAP_MOVED) != 0 {
        xid = HeapTupleHeaderGetXvac(tuple);
        if TransactionIdIsNormal(xid) {
            Assert!(TransactionIdPrecedesOrEquals((*cutoffs).relfrozenxid, xid));
            if TransactionIdPrecedes(xid, *NoFreezePageRelfrozenXid) {
                *NoFreezePageRelfrozenXid = xid;
            }
            /* heap_prepare_freeze_tuple forces xvac freezing */
            freeze = true;
        }
    }

    freeze
}

/*
 * Maintain snapshotConflictHorizon for caller by ratcheting forward its value
 * using any committed XIDs contained in 'tuple', an obsolescent heap tuple
 * that caller is in the process of physically removing, e.g. via HOT pruning
 * or index deletion.
 *
 * Caller must initialize its value to InvalidTransactionId, which is
 * generally interpreted as "definitely no need for a recovery conflict".
 * Final value must reflect all heap tuples that caller will physically remove
 * (or remove TID references to) via its ongoing pruning/deletion operation.
 * ResolveRecoveryConflictWithSnapshot() is passed the final value (taken from
 * caller's WAL record) by REDO routine when it replays caller's operation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HeapTupleHeaderAdvanceConflictHorizon(
    tuple: HeapTupleHeader,
    snapshotConflictHorizon: *mut TransactionId,
) {
    let xmin: TransactionId = HeapTupleHeaderGetXmin(tuple);
    let xmax: TransactionId = HeapTupleHeaderGetUpdateXid(tuple);
    let xvac: TransactionId = HeapTupleHeaderGetXvac(tuple);

    if ((*tuple).t_infomask as c_int & HEAP_MOVED) != 0 {
        if TransactionIdPrecedes(*snapshotConflictHorizon, xvac) {
            *snapshotConflictHorizon = xvac;
        }
    }

    /*
     * Ignore tuples inserted by an aborted transaction or if the tuple was
     * updated/deleted by the inserting transaction.
     *
     * Look for a committed hint bit, or if no xmin bit is set, check clog.
     */
    if HeapTupleHeaderXminCommitted(tuple)
        || (!HeapTupleHeaderXminInvalid(tuple) && TransactionIdDidCommit(xmin))
    {
        if xmax != xmin && TransactionIdFollows(xmax, *snapshotConflictHorizon) {
            *snapshotConflictHorizon = xmax;
        }
    }
}

/* #ifdef USE_PREFETCH */
/*
 * Helper function for heap_index_delete_tuples.  Issues prefetch requests for
 * prefetch_count buffers.  The prefetch_state keeps track of all the buffers
 * we can prefetch, and which have already been prefetched; each call to this
 * function picks up where the previous call left off.
 *
 * Note: we expect the deltids array to be sorted in an order that groups TIDs
 * by heap block, with all TIDs for each block appearing together in exactly
 * one group.
 */
#[cfg(USE_PREFETCH)]
unsafe fn index_delete_prefetch_buffer(
    rel: Relation,
    prefetch_state: *mut IndexDeletePrefetchState,
    prefetch_count: c_int,
) {
    let mut cur_hblkno: BlockNumber = (*prefetch_state).cur_hblkno;
    let mut count: c_int = 0;
    let mut i: c_int;
    let ndeltids: c_int = (*prefetch_state).ndeltids;
    let deltids: *mut TM_IndexDelete = (*prefetch_state).deltids;

    i = (*prefetch_state).next_item;
    while i < ndeltids && count < prefetch_count {
        let htid: ItemPointer = &raw mut (*deltids.wrapping_offset(i as isize)).tid;

        if cur_hblkno == InvalidBlockNumber || ItemPointerGetBlockNumber(htid) != cur_hblkno {
            cur_hblkno = ItemPointerGetBlockNumber(htid);
            PrefetchBuffer(rel, MAIN_FORKNUM, cur_hblkno);
            count += 1;
        }
        i += 1;
    }

    /*
     * Save the prefetch position so that next time we can continue from that
     * position.
     */
    (*prefetch_state).next_item = i;
    (*prefetch_state).cur_hblkno = cur_hblkno;
}
/* #endif */

/*
 * Helper function for heap_index_delete_tuples.  Checks for index corruption
 * involving an invalid TID in index AM caller's index page.
 *
 * This is an ideal place for these checks.  The index AM must hold a buffer
 * lock on the index page containing the TIDs we examine here, so we don't
 * have to worry about concurrent VACUUMs at all.  We can be sure that the
 * index is corrupt when htid points directly to an LP_UNUSED item or
 * heap-only tuple, which is not the case during standard index scans.
 */
#[inline]
unsafe fn index_delete_check_htid(
    delstate: *mut TM_IndexDeleteOp,
    page: Page,
    maxoff: OffsetNumber,
    htid: *const ItemPointerData,
    istatus: *mut TM_IndexStatus,
) {
    pg_func!(index_delete_check_htid);
    let indexpagehoffnum: OffsetNumber = ItemPointerGetOffsetNumber(htid);
    let iid: ItemId;

    Assert!(OffsetNumberIsValid((*istatus).idxoffnum));

    if unlikely(indexpagehoffnum > maxoff) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INDEX_CORRUPTED),
            errmsg_internal!(
                "heap tid from index tuple (%u,%u) points past end of heap page line pointer array at offset %u of block %u in index \"%s\"",
                ItemPointerGetBlockNumber(htid),
                indexpagehoffnum as c_uint,
                (*istatus).idxoffnum as c_uint,
                (*delstate).iblknum,
                RelationGetRelationName((*delstate).irel)
            )
        );
    }

    iid = PageGetItemId(page, indexpagehoffnum);
    if unlikely(!ItemIdIsUsed(iid)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INDEX_CORRUPTED),
            errmsg_internal!(
                "heap tid from index tuple (%u,%u) points to unused heap page item at offset %u of block %u in index \"%s\"",
                ItemPointerGetBlockNumber(htid),
                indexpagehoffnum as c_uint,
                (*istatus).idxoffnum as c_uint,
                (*delstate).iblknum,
                RelationGetRelationName((*delstate).irel)
            )
        );
    }

    if ItemIdHasStorage(iid) {
        let htup: HeapTupleHeader;

        Assert!(ItemIdIsNormal(iid));
        htup = PageGetItem(page, iid) as HeapTupleHeader;

        if unlikely(HeapTupleHeaderIsHeapOnly(htup)) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INDEX_CORRUPTED),
                errmsg_internal!(
                    "heap tid from index tuple (%u,%u) points to heap-only tuple at offset %u of block %u in index \"%s\"",
                    ItemPointerGetBlockNumber(htid),
                    indexpagehoffnum as c_uint,
                    (*istatus).idxoffnum as c_uint,
                    (*delstate).iblknum,
                    RelationGetRelationName((*delstate).irel)
                )
            );
        }
    }
}

/*
 * heapam implementation of tableam's index_delete_tuples interface.
 *
 * This helper function is called by index AMs during index tuple deletion.
 * See tableam header comments for an explanation of the interface implemented
 * here and a general theory of operation.  Note that each call here is either
 * a simple index deletion call, or a bottom-up index deletion call.
 *
 * It's possible for this to generate a fair amount of I/O, since we may be
 * deleting hundreds of tuples from a single index block.  To amortize that
 * cost to some degree, this uses prefetching and combines repeat accesses to
 * the same heap block.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_index_delete_tuples(
    rel: Relation,
    delstate: *mut TM_IndexDeleteOp,
) -> TransactionId {
    /* Initial assumption is that earlier pruning took care of conflict */
    let mut snapshotConflictHorizon: TransactionId = InvalidTransactionId;
    let mut blkno: BlockNumber = InvalidBlockNumber;
    let mut buf: Buffer = InvalidBuffer;
    let mut page: Page = null_mut();
    let mut maxoff: OffsetNumber = InvalidOffsetNumber;
    let mut priorXmax: TransactionId;
    /* #ifdef USE_PREFETCH */
    /* uninitialized in the C; every field is assigned below */
    #[cfg(USE_PREFETCH)]
    let mut prefetch_state: IndexDeletePrefetchState = zeroed();
    #[cfg(USE_PREFETCH)]
    let mut prefetch_distance: c_int;
    /* #endif */
    /*
     * uninitialized in the C; InitNonVacuumableSnapshot sets the two fields
     * that the visibility test reads
     */
    let mut SnapshotNonVacuumable: SnapshotData = zeroed();
    let mut finalndeltids: c_int = 0;
    let mut nblocksaccessed: c_int = 0;

    /* State that's only used in bottom-up index deletion case */
    let mut nblocksfavorable: c_int = 0;
    let mut curtargetfreespace: c_int = (*delstate).bottomupfreespace;
    let mut lastfreespace: c_int = 0;
    let mut actualfreespace: c_int = 0;
    let mut bottomup_final_block: bool = false;

    InitNonVacuumableSnapshot(&raw mut SnapshotNonVacuumable, GlobalVisTestFor(rel));

    /* Sort caller's deltids array by TID for further processing */
    index_delete_sort(delstate);

    /*
     * Bottom-up case: resort deltids array in an order attuned to where the
     * greatest number of promising TIDs are to be found, and determine how
     * many blocks from the start of sorted array should be considered
     * favorable.  This will also shrink the deltids array in order to
     * eliminate completely unfavorable blocks up front.
     */
    if (*delstate).bottomup {
        nblocksfavorable = bottomup_sort_and_shrink(delstate);
    }

    /* #ifdef USE_PREFETCH */
    #[cfg(USE_PREFETCH)]
    {
        /* Initialize prefetch state. */
        prefetch_state.cur_hblkno = InvalidBlockNumber;
        prefetch_state.next_item = 0;
        prefetch_state.ndeltids = (*delstate).ndeltids;
        prefetch_state.deltids = (*delstate).deltids;

        /*
         * Determine the prefetch distance that we will attempt to maintain.
         *
         * Since the caller holds a buffer lock somewhere in rel, we'd better make
         * sure that isn't a catalog relation before we call code that does
         * syscache lookups, to avoid risk of deadlock.
         */
        if IsCatalogRelation(rel) {
            prefetch_distance = maintenance_io_concurrency;
        } else {
            prefetch_distance =
                get_tablespace_maintenance_io_concurrency((*(*rel).rd_rel).reltablespace);
        }

        /* Cap initial prefetch distance for bottom-up deletion caller */
        if (*delstate).bottomup {
            Assert!(nblocksfavorable >= 1);
            Assert!(nblocksfavorable <= BOTTOMUP_MAX_NBLOCKS);
            prefetch_distance = Min(prefetch_distance, nblocksfavorable);
        }

        /* Start prefetching. */
        index_delete_prefetch_buffer(rel, &raw mut prefetch_state, prefetch_distance);
    }
    /* #endif */

    /* Iterate over deltids, determine which to delete, check their horizon */
    Assert!((*delstate).ndeltids > 0);
    let mut i: c_int = 0;
    while i < (*delstate).ndeltids {
        let ideltid: *mut TM_IndexDelete = (*delstate).deltids.wrapping_offset(i as isize);
        let istatus: *mut TM_IndexStatus =
            (*delstate).status.wrapping_offset((*ideltid).id as isize);
        let htid: ItemPointer = &raw mut (*ideltid).tid;
        let mut offnum: OffsetNumber;

        /*
         * Read buffer, and perform required extra steps each time a new block
         * is encountered.  Avoid refetching if it's the same block as the one
         * from the last htid.
         */
        if blkno == InvalidBlockNumber || ItemPointerGetBlockNumber(htid) != blkno {
            /*
             * Consider giving up early for bottom-up index deletion caller
             * first. (Only prefetch next-next block afterwards, when it
             * becomes clear that we're at least going to access the next
             * block in line.)
             *
             * Sometimes the first block frees so much space for bottom-up
             * caller that the deletion process can end without accessing any
             * more blocks.  It is usually necessary to access 2 or 3 blocks
             * per bottom-up deletion operation, though.
             */
            if (*delstate).bottomup {
                /*
                 * We often allow caller to delete a few additional items
                 * whose entries we reached after the point that space target
                 * from caller was satisfied.  The cost of accessing the page
                 * was already paid at that point, so it made sense to finish
                 * it off.  When that happened, we finalize everything here
                 * (by finishing off the whole bottom-up deletion operation
                 * without needlessly paying the cost of accessing any more
                 * blocks).
                 */
                if bottomup_final_block {
                    break;
                }

                /*
                 * Give up when we didn't enable our caller to free any
                 * additional space as a result of processing the page that we
                 * just finished up with.  This rule is the main way in which
                 * we keep the cost of bottom-up deletion under control.
                 */
                if nblocksaccessed >= 1 && actualfreespace == lastfreespace {
                    break;
                }
                lastfreespace = actualfreespace; /* for next time */

                /*
                 * Deletion operation (which is bottom-up) will definitely
                 * access the next block in line.  Prepare for that now.
                 *
                 * Decay target free space so that we don't hang on for too
                 * long with a marginal case. (Space target is only truly
                 * helpful when it allows us to recognize that we don't need
                 * to access more than 1 or 2 blocks to satisfy caller due to
                 * agreeable workload characteristics.)
                 *
                 * We are a bit more patient when we encounter contiguous
                 * blocks, though: these are treated as favorable blocks.  The
                 * decay process is only applied when the next block in line
                 * is not a favorable/contiguous block.  This is not an
                 * exception to the general rule; we still insist on finding
                 * at least one deletable item per block accessed.  See
                 * bottomup_nblocksfavorable() for full details of the theory
                 * behind favorable blocks and heap block locality in general.
                 *
                 * Note: The first block in line is always treated as a
                 * favorable block, so the earliest possible point that the
                 * decay can be applied is just before we access the second
                 * block in line.  The Assert() verifies this for us.
                 */
                Assert!(nblocksaccessed > 0 || nblocksfavorable > 0);
                if nblocksfavorable > 0 {
                    nblocksfavorable -= 1;
                } else {
                    curtargetfreespace = curtargetfreespace.wrapping_div(2);
                }
            }

            /* release old buffer */
            if BufferIsValid(buf) {
                UnlockReleaseBuffer(buf);
            }

            blkno = ItemPointerGetBlockNumber(htid);
            buf = ReadBuffer(rel, blkno);
            nblocksaccessed += 1;
            Assert!(!(*delstate).bottomup || nblocksaccessed <= BOTTOMUP_MAX_NBLOCKS);

            /* #ifdef USE_PREFETCH */

            /*
             * To maintain the prefetch distance, prefetch one more page for
             * each page we read.
             */
            #[cfg(USE_PREFETCH)]
            index_delete_prefetch_buffer(rel, &raw mut prefetch_state, 1);
            /* #endif */

            LockBuffer(buf, BUFFER_LOCK_SHARE);

            page = BufferGetPage(buf);
            maxoff = PageGetMaxOffsetNumber(page);
        }

        /*
         * In passing, detect index corruption involving an index page with a
         * TID that points to a location in the heap that couldn't possibly be
         * correct.  We only do this with actual TIDs from caller's index page
         * (not items reached by traversing through a HOT chain).
         */
        index_delete_check_htid(delstate, page, maxoff, htid, istatus);

        if (*istatus).knowndeletable {
            Assert!(!(*delstate).bottomup && !(*istatus).promising);
        } else {
            let mut tmp: ItemPointerData = *htid;
            /* uninitialized in the C; filled by heap_hot_search_buffer */
            let mut heapTuple: MaybeUninit<HeapTupleData> = MaybeUninit::uninit();

            /* Are any tuples from this HOT chain non-vacuumable? */
            if heap_hot_search_buffer(
                &raw mut tmp,
                rel,
                buf,
                &raw mut SnapshotNonVacuumable,
                heapTuple.as_mut_ptr(),
                null_mut(),
                true,
            ) {
                i += 1;
                continue; /* can't delete entry */
            }

            /* Caller will delete, since whole HOT chain is vacuumable */
            (*istatus).knowndeletable = true;

            /* Maintain index free space info for bottom-up deletion case */
            if (*delstate).bottomup {
                Assert!((*istatus).freespace > 0);
                actualfreespace = actualfreespace.wrapping_add((*istatus).freespace as c_int);
                if actualfreespace >= curtargetfreespace {
                    bottomup_final_block = true;
                }
            }
        }

        /*
         * Maintain snapshotConflictHorizon value for deletion operation as a
         * whole by advancing current value using heap tuple headers.  This is
         * loosely based on the logic for pruning a HOT chain.
         */
        offnum = ItemPointerGetOffsetNumber(htid);
        priorXmax = InvalidTransactionId; /* cannot check first XMIN */
        loop {
            let lp: ItemId;
            let htup: HeapTupleHeader;

            /* Sanity check (pure paranoia) */
            if offnum < FirstOffsetNumber {
                break;
            }

            /*
             * An offset past the end of page's line pointer array is possible
             * when the array was truncated
             */
            if offnum > maxoff {
                break;
            }

            lp = PageGetItemId(page, offnum);
            if ItemIdIsRedirected(lp) {
                offnum = ItemIdGetRedirect(lp) as OffsetNumber;
                continue;
            }

            /*
             * We'll often encounter LP_DEAD line pointers (especially with an
             * entry marked knowndeletable by our caller up front).  No heap
             * tuple headers get examined for an htid that leads us to an
             * LP_DEAD item.  This is okay because the earlier pruning
             * operation that made the line pointer LP_DEAD in the first place
             * must have considered the original tuple header as part of
             * generating its own snapshotConflictHorizon value.
             *
             * Relying on XLOG_HEAP2_PRUNE_VACUUM_SCAN records like this is
             * the same strategy that index vacuuming uses in all cases. Index
             * VACUUM WAL records don't even have a snapshotConflictHorizon
             * field of their own for this reason.
             */
            if !ItemIdIsNormal(lp) {
                break;
            }

            htup = PageGetItem(page, lp) as HeapTupleHeader;

            /*
             * Check the tuple XMIN against prior XMAX, if any
             */
            if TransactionIdIsValid(priorXmax)
                && !TransactionIdEquals(HeapTupleHeaderGetXmin(htup), priorXmax)
            {
                break;
            }

            HeapTupleHeaderAdvanceConflictHorizon(htup, &raw mut snapshotConflictHorizon);

            /*
             * If the tuple is not HOT-updated, then we are at the end of this
             * HOT-chain.  No need to visit later tuples from the same update
             * chain (they get their own index entries) -- just move on to
             * next htid from index AM caller.
             */
            if !HeapTupleHeaderIsHotUpdated(htup) {
                break;
            }

            /* Advance to next HOT chain member */
            Assert!(ItemPointerGetBlockNumber(&raw const (*htup).t_ctid) == blkno);
            offnum = ItemPointerGetOffsetNumber(&raw const (*htup).t_ctid);
            priorXmax = HeapTupleHeaderGetUpdateXid(htup);
        }

        /* Enable further/final shrinking of deltids for caller */
        finalndeltids = i + 1;
        i += 1;
    }

    UnlockReleaseBuffer(buf);

    /*
     * Shrink deltids array to exclude non-deletable entries at the end.  This
     * is not just a minor optimization.  Final deltids array size might be
     * zero for a bottom-up caller.  Index AM is explicitly allowed to rely on
     * ndeltids being zero in all cases with zero total deletable entries.
     */
    Assert!(finalndeltids > 0 || (*delstate).bottomup);
    (*delstate).ndeltids = finalndeltids;

    snapshotConflictHorizon
}

/*
 * Specialized inlineable comparison function for index_delete_sort()
 */
#[inline]
unsafe fn index_delete_sort_cmp(
    deltid1: *mut TM_IndexDelete,
    deltid2: *mut TM_IndexDelete,
) -> c_int {
    let tid1: ItemPointer = &raw mut (*deltid1).tid;
    let tid2: ItemPointer = &raw mut (*deltid2).tid;

    {
        let blk1: BlockNumber = ItemPointerGetBlockNumber(tid1);
        let blk2: BlockNumber = ItemPointerGetBlockNumber(tid2);

        if blk1 != blk2 {
            return if blk1 < blk2 { -1 } else { 1 };
        }
    }
    {
        let pos1: OffsetNumber = ItemPointerGetOffsetNumber(tid1);
        let pos2: OffsetNumber = ItemPointerGetOffsetNumber(tid2);

        if pos1 != pos2 {
            return if pos1 < pos2 { -1 } else { 1 };
        }
    }

    Assert!(false);

    0
}

/*
 * Sort deltids array from delstate by TID.  This prepares it for further
 * processing by heap_index_delete_tuples().
 *
 * This operation becomes a noticeable consumer of CPU cycles with some
 * workloads, so we go to the trouble of specialization/micro optimization.
 * We use shellsort for this because it's easy to specialize, compiles to
 * relatively few instructions, and is adaptive to presorted inputs/subsets
 * (which are typical here).
 */
unsafe fn index_delete_sort(delstate: *mut TM_IndexDeleteOp) {
    let deltids: *mut TM_IndexDelete = (*delstate).deltids;
    let ndeltids: c_int = (*delstate).ndeltids;

    /*
     * PERF: 19.0 sorts with the shellsort below, comparing by block number
     * and then by offset number (index_delete_sort_cmp(), which asserts
     * that no two TIDs are equal).  Here each 8-byte entry is rewritten in
     * place as one integer whose order is that one: block number, then
     * offset number (and then the id, which never decides since the TIDs
     * differ), the integers are sorted with core's unstable sort, and the
     * entries are written back.  With distinct keys there is exactly one
     * sorted order, so the array ends up as 19.0 leaves it.  The array is
     * palloc'd, so 8-aligned; were it not, the shellsort runs.
     */
    if ndeltids > 1 && (deltids as usize).is_multiple_of(align_of::<u64>()) {
        let keys: *mut u64 = deltids as *mut u64;
        let n: usize = ndeltids as usize;
        let mut i: usize;

        i = 0;
        while i < n {
            let d: TM_IndexDelete = *deltids.add(i);

            *keys.add(i) = ((ItemPointerGetBlockNumber(&raw const d.tid) as u64) << 32)
                | ((ItemPointerGetOffsetNumber(&raw const d.tid) as u64) << 16)
                | (d.id as u16 as u64);
            i += 1;
        }
        core::slice::from_raw_parts_mut(keys, n).sort_unstable();
        i = 0;
        while i < n {
            let k: u64 = *keys.add(i);
            let mut d: TM_IndexDelete = zeroed();

            ItemPointerSet(
                &raw mut d.tid,
                (k >> 32) as BlockNumber,
                (k >> 16) as OffsetNumber,
            );
            d.id = k as u16 as int16;
            *deltids.add(i) = d;
            i += 1;
        }
        Assert!({
            let mut sorted = true;
            let mut j: c_int = 1;
            while j < ndeltids {
                if index_delete_sort_cmp(deltids.add((j - 1) as usize), deltids.add(j as usize))
                    >= 0
                {
                    sorted = false;
                }
                j += 1;
            }
            sorted
        });
        return;
    }

    /*
     * Shellsort gap sequence (taken from Sedgewick-Incerpi paper).
     *
     * This implementation is fast with array sizes up to ~4500.  This covers
     * all supported BLCKSZ values.
     */
    let gaps: [c_int; 9] = [1968, 861, 336, 112, 48, 21, 7, 3, 1];

    /* Think carefully before changing anything here -- keep swaps cheap */
    const _: () = assert!(
        size_of::<TM_IndexDelete>() <= 8,
        "element size exceeds 8 bytes"
    );

    let mut g: c_int = 0;
    while (g as usize) < gaps.len() {
        let hi: c_int = *gaps.as_ptr().add(g as usize);
        let mut i: c_int = hi;
        while i < ndeltids {
            let mut d: TM_IndexDelete = *deltids.add(i as usize);
            let mut j: c_int = i;

            while j >= hi && index_delete_sort_cmp(deltids.add((j - hi) as usize), &raw mut d) >= 0
            {
                *deltids.add(j as usize) = *deltids.add((j - hi) as usize);
                j -= hi;
            }
            *deltids.add(j as usize) = d;
            i += 1;
        }
        g += 1;
    }
}

/*
 * Returns how many blocks should be considered favorable/contiguous for a
 * bottom-up index deletion pass.  This is a number of heap blocks that starts
 * from and includes the first block in line.
 *
 * There is always at least one favorable block during bottom-up index
 * deletion.  In the worst case (i.e. with totally random heap blocks) the
 * first block in line (the only favorable block) can be thought of as a
 * degenerate array of contiguous blocks that consists of a single block.
 * heap_index_delete_tuples() will expect this.
 *
 * Caller passes blockgroups, a description of the final order that deltids
 * will be sorted in for heap_index_delete_tuples() bottom-up index deletion
 * processing.  Note that deltids need not actually be sorted just yet (caller
 * only passes deltids to us so that we can interpret blockgroups).
 *
 * You might guess that the existence of contiguous blocks cannot matter much,
 * since in general the main factor that determines which blocks we visit is
 * the number of promising TIDs, which is a fixed hint from the index AM.
 * We're not really targeting the general case, though -- the actual goal is
 * to adapt our behavior to a wide variety of naturally occurring conditions.
 * The effects of most of the heuristics we apply are only noticeable in the
 * aggregate, over time and across many _related_ bottom-up index deletion
 * passes.
 *
 * Deeming certain blocks favorable allows heapam to recognize and adapt to
 * workloads where heap blocks visited during bottom-up index deletion can be
 * accessed contiguously, in the sense that each newly visited block is the
 * neighbor of the block that bottom-up deletion just finished processing (or
 * close enough to it).  It will likely be cheaper to access more favorable
 * blocks sooner rather than later (e.g. in this pass, not across a series of
 * related bottom-up passes).  Either way it is probably only a matter of time
 * (or a matter of further correlated version churn) before all blocks that
 * appear together as a single large batch of favorable blocks get accessed by
 * _some_ bottom-up pass.  Large batches of favorable blocks tend to either
 * appear almost constantly or not even once (it all depends on per-index
 * workload characteristics).
 *
 * Note that the blockgroups sort order applies a power-of-two bucketing
 * scheme that creates opportunities for contiguous groups of blocks to get
 * batched together, at least with workloads that are naturally amenable to
 * being driven by heap block locality.  This doesn't just enhance the spatial
 * locality of bottom-up heap block processing in the obvious way.  It also
 * enables temporal locality of access, since sorting by heap block number
 * naturally tends to make the bottom-up processing order deterministic.
 *
 * Consider the following example to get a sense of how temporal locality
 * might matter: There is a heap relation with several indexes, each of which
 * is low to medium cardinality.  It is subject to constant non-HOT updates.
 * The updates are skewed (in one part of the primary key, perhaps).  None of
 * the indexes are logically modified by the UPDATE statements (if they were
 * then bottom-up index deletion would not be triggered in the first place).
 * Naturally, each new round of index tuples (for each heap tuple that gets a
 * heap_update() call) will have the same heap TID in each and every index.
 * Since these indexes are low cardinality and never get logically modified,
 * heapam processing during bottom-up deletion passes will access heap blocks
 * in approximately sequential order.  Temporal locality of access occurs due
 * to bottom-up deletion passes behaving very similarly across each of the
 * indexes at any given moment.  This keeps the number of buffer misses needed
 * to visit heap blocks to a minimum.
 */
unsafe fn bottomup_nblocksfavorable(
    blockgroups: *mut IndexDeleteCounts,
    nblockgroups: c_int,
    deltids: *mut TM_IndexDelete,
) -> c_int {
    let mut lastblock: int64 = -1;
    let mut nblocksfavorable: c_int = 0;

    Assert!(nblockgroups >= 1);
    Assert!(nblockgroups <= BOTTOMUP_MAX_NBLOCKS);

    /*
     * We tolerate heap blocks that will be accessed only slightly out of
     * physical order.  Small blips occur when a pair of almost-contiguous
     * blocks happen to fall into different buckets (perhaps due only to a
     * small difference in npromisingtids that the bucketing scheme didn't
     * quite manage to ignore).  We effectively ignore these blips by applying
     * a small tolerance.  The precise tolerance we use is a little arbitrary,
     * but it works well enough in practice.
     */
    let mut b: c_int = 0;
    while b < nblockgroups {
        let group: *mut IndexDeleteCounts = blockgroups.wrapping_offset(b as isize);
        let firstdtid: *mut TM_IndexDelete = deltids.wrapping_offset((*group).ifirsttid as isize);
        let block: BlockNumber = ItemPointerGetBlockNumber(&raw const (*firstdtid).tid);

        if lastblock != -1
            && ((block as int64) < lastblock.wrapping_sub(BOTTOMUP_TOLERANCE_NBLOCKS as int64)
                || (block as int64) > lastblock.wrapping_add(BOTTOMUP_TOLERANCE_NBLOCKS as int64))
        {
            break;
        }

        nblocksfavorable += 1;
        lastblock = block as int64;
        b += 1;
    }

    /* Always indicate that there is at least 1 favorable block */
    Assert!(nblocksfavorable >= 1);

    nblocksfavorable
}

/*
 * qsort comparison function for bottomup_sort_and_shrink()
 */
unsafe extern "C" fn bottomup_sort_and_shrink_cmp(
    arg1: *const c_void,
    arg2: *const c_void,
) -> c_int {
    let group1: *const IndexDeleteCounts = arg1 as *const IndexDeleteCounts;
    let group2: *const IndexDeleteCounts = arg2 as *const IndexDeleteCounts;

    /*
     * Most significant field is npromisingtids (which we invert the order of
     * so as to sort in desc order).
     *
     * Caller should have already normalized npromisingtids fields into
     * power-of-two values (buckets).
     */
    if (*group1).npromisingtids > (*group2).npromisingtids {
        return -1;
    }
    if (*group1).npromisingtids < (*group2).npromisingtids {
        return 1;
    }

    /*
     * Tiebreak: desc ntids sort order.
     *
     * We cannot expect power-of-two values for ntids fields.  We should
     * behave as if they were already rounded up for us instead.
     */
    if (*group1).ntids != (*group2).ntids {
        let ntids1: uint32 = pg_nextpower2_32((*group1).ntids as uint32);
        let ntids2: uint32 = pg_nextpower2_32((*group2).ntids as uint32);

        if ntids1 > ntids2 {
            return -1;
        }
        if ntids1 < ntids2 {
            return 1;
        }
    }

    /*
     * Tiebreak: asc offset-into-deltids-for-block (offset to first TID for
     * block in deltids array) order.
     *
     * This is equivalent to sorting in ascending heap block number order
     * (among otherwise equal subsets of the array).  This approach allows us
     * to avoid accessing the out-of-line TID.  (We rely on the assumption
     * that the deltids array was sorted in ascending heap TID order when
     * these offsets to the first TID from each heap block group were formed.)
     */
    if (*group1).ifirsttid > (*group2).ifirsttid {
        return 1;
    }
    if (*group1).ifirsttid < (*group2).ifirsttid {
        return -1;
    }

    pg_unreachable()

    /* return 0; (after pg_unreachable() in the C) */
}

/*
 * heap_index_delete_tuples() helper function for bottom-up deletion callers.
 *
 * Sorts deltids array in the order needed for useful processing by bottom-up
 * deletion.  The array should already be sorted in TID order when we're
 * called.  The sort process groups heap TIDs from deltids into heap block
 * groupings.  Earlier/more-promising groups/blocks are usually those that are
 * known to have the most "promising" TIDs.
 *
 * Sets new size of deltids array (ndeltids) in state.  deltids will only have
 * TIDs from the BOTTOMUP_MAX_NBLOCKS most promising heap blocks when we
 * return.  This often means that deltids will be shrunk to a small fraction
 * of its original size (we eliminate many heap blocks from consideration for
 * caller up front).
 *
 * Returns the number of "favorable" blocks.  See bottomup_nblocksfavorable()
 * for a definition and full details.
 */
unsafe fn bottomup_sort_and_shrink(delstate: *mut TM_IndexDeleteOp) -> c_int {
    let blockgroups: *mut IndexDeleteCounts;
    let reordereddeltids: *mut TM_IndexDelete;
    let mut curblock: BlockNumber = InvalidBlockNumber;
    let mut nblockgroups: c_int = 0;
    let mut ncopied: c_int = 0;
    let nblocksfavorable: c_int;

    Assert!((*delstate).bottomup);
    Assert!((*delstate).ndeltids > 0);

    /* Calculate per-heap-block count of TIDs */
    blockgroups = palloc_array::<IndexDeleteCounts>((*delstate).ndeltids as Size);
    let mut i: c_int = 0;
    while i < (*delstate).ndeltids {
        let ideltid: *mut TM_IndexDelete = (*delstate).deltids.wrapping_offset(i as isize);
        let istatus: *mut TM_IndexStatus =
            (*delstate).status.wrapping_offset((*ideltid).id as isize);
        let htid: ItemPointer = &raw mut (*ideltid).tid;
        let promising: bool = (*istatus).promising;

        if curblock != ItemPointerGetBlockNumber(htid) {
            /* New block group */
            nblockgroups += 1;

            Assert!(curblock < ItemPointerGetBlockNumber(htid) || !BlockNumberIsValid(curblock));

            curblock = ItemPointerGetBlockNumber(htid);
            (*blockgroups.wrapping_offset((nblockgroups - 1) as isize)).ifirsttid = i as int16;
            (*blockgroups.wrapping_offset((nblockgroups - 1) as isize)).ntids = 1;
            (*blockgroups.wrapping_offset((nblockgroups - 1) as isize)).npromisingtids = 0;
        } else {
            let group: *mut IndexDeleteCounts =
                blockgroups.wrapping_offset((nblockgroups - 1) as isize);
            (*group).ntids = (*group).ntids.wrapping_add(1);
        }

        if promising {
            let group: *mut IndexDeleteCounts =
                blockgroups.wrapping_offset((nblockgroups - 1) as isize);
            (*group).npromisingtids = (*group).npromisingtids.wrapping_add(1);
        }
        i += 1;
    }

    /*
     * We're about ready to sort block groups to determine the optimal order
     * for visiting heap blocks.  But before we do, round the number of
     * promising tuples for each block group up to the next power-of-two,
     * unless it is very low (less than 4), in which case we round up to 4.
     * npromisingtids is far too noisy to trust when choosing between a pair
     * of block groups that both have very low values.
     *
     * This scheme divides heap blocks/block groups into buckets.  Each bucket
     * contains blocks that have _approximately_ the same number of promising
     * TIDs as each other.  The goal is to ignore relatively small differences
     * in the total number of promising entries, so that the whole process can
     * give a little weight to heapam factors (like heap block locality)
     * instead.  This isn't a trade-off, really -- we have nothing to lose. It
     * would be foolish to interpret small differences in npromisingtids
     * values as anything more than noise.
     *
     * We tiebreak on nhtids when sorting block group subsets that have the
     * same npromisingtids, but this has the same issues as npromisingtids,
     * and so nhtids is subject to the same power-of-two bucketing scheme. The
     * only reason that we don't fix nhtids in the same way here too is that
     * we'll need accurate nhtids values after the sort.  We handle nhtids
     * bucketization dynamically instead (in the sort comparator).
     *
     * See bottomup_nblocksfavorable() for a full explanation of when and how
     * heap locality/favorable blocks can significantly influence when and how
     * heap blocks are accessed.
     */
    let mut b: c_int = 0;
    while b < nblockgroups {
        let group: *mut IndexDeleteCounts = blockgroups.wrapping_offset(b as isize);

        /* Better off falling back on nhtids with low npromisingtids */
        if (*group).npromisingtids <= 4 {
            (*group).npromisingtids = 4;
        } else {
            (*group).npromisingtids = pg_nextpower2_32((*group).npromisingtids as uint32) as int16;
        }
        b += 1;
    }

    /* Sort groups and rearrange caller's deltids array */
    qsort(
        blockgroups,
        nblockgroups as usize,
        size_of::<IndexDeleteCounts>(),
        bottomup_sort_and_shrink_cmp,
    );
    reordereddeltids =
        palloc(((*delstate).ndeltids as usize).wrapping_mul(size_of::<TM_IndexDelete>()))
            as *mut TM_IndexDelete;

    nblockgroups = Min(BOTTOMUP_MAX_NBLOCKS, nblockgroups);
    /* Determine number of favorable blocks at the start of final deltids */
    nblocksfavorable = bottomup_nblocksfavorable(blockgroups, nblockgroups, (*delstate).deltids);

    let mut b: c_int = 0;
    while b < nblockgroups {
        let group: *mut IndexDeleteCounts = blockgroups.wrapping_offset(b as isize);
        let firstdtid: *mut TM_IndexDelete = (*delstate)
            .deltids
            .wrapping_offset((*group).ifirsttid as isize);

        memcpy(
            reordereddeltids.wrapping_offset(ncopied as isize) as *mut c_void,
            firstdtid as *const c_void,
            size_of::<TM_IndexDelete>().wrapping_mul((*group).ntids as c_int as usize),
        );
        ncopied = ncopied.wrapping_add((*group).ntids as c_int);
        b += 1;
    }

    /* Copy final grouped and sorted TIDs back into start of caller's array */
    memcpy(
        (*delstate).deltids as *mut c_void,
        reordereddeltids as *const c_void,
        size_of::<TM_IndexDelete>().wrapping_mul(ncopied as usize),
    );
    (*delstate).ndeltids = ncopied;

    pfree(reordereddeltids as *mut c_void);
    pfree(blockgroups as *mut c_void);

    nblocksfavorable
}

/*
 * Perform XLogInsert for a heap-update operation.  Caller must already
 * have modified the buffer(s) and marked them dirty.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn log_heap_update(
    reln: Relation,
    oldbuf: Buffer,
    vmbuffer_old: Buffer,
    newbuf: Buffer,
    vmbuffer_new: Buffer,
    oldtup: HeapTuple,
    newtup: HeapTuple,
    old_key_tuple: HeapTuple,
    all_visible_cleared: bool,
    new_all_visible_cleared: bool,
    walLogical: bool,
) -> XLogRecPtr {
    /*
     * uninitialized in the C; its 14 registered bytes (SizeOfHeapUpdate) are
     * all assigned below, the 2 padding bytes after them are not registered
     */
    let mut xlrec: xl_heap_update = zeroed();
    /*
     * uninitialized in the C; its 5 registered bytes (SizeOfHeapHeader) are
     * all assigned below, the padding byte after them is not registered
     */
    let mut xlhdr: xl_heap_header = zeroed();
    /* the same for xlhdr_idx */
    let mut xlhdr_idx: xl_heap_header = zeroed();
    let mut info: uint8;
    /* uninitialized in the C; both elements are assigned before it is registered */
    let mut prefix_suffix: [uint16; 2] = [0; 2];
    let mut prefixlen: uint16 = 0;
    let mut suffixlen: uint16 = 0;
    let recptr: XLogRecPtr;
    let page: Page = BufferGetPage(newbuf);
    let need_tuple_data: bool = walLogical && RelationIsLogicallyLogged(reln);
    let init: bool;
    let mut bufflags: c_int;

    /* Caller should not call me on a non-WAL-logged relation */
    Assert!(RelationNeedsWAL(reln));

    XLogBeginInsert();

    if HeapTupleIsHeapOnly(newtup) {
        info = XLOG_HEAP_HOT_UPDATE as uint8;
    } else {
        info = XLOG_HEAP_UPDATE as uint8;
    }

    /*
     * If the old and new tuple are on the same page, we only need to log the
     * parts of the new tuple that were changed.  That saves on the amount of
     * WAL we need to write.  Currently, we just count any unchanged bytes in
     * the beginning and end of the tuple.  That's quick to check, and
     * perfectly covers the common case that only one field is updated.
     *
     * We could do this even if the old and new tuple are on different pages,
     * but only if we don't make a full-page image of the old page, which is
     * difficult to know in advance.  Also, if the old tuple is corrupt for
     * some reason, it would allow the corruption to propagate the new page,
     * so it seems best to avoid.  Under the general assumption that most
     * updates tend to create the new tuple version on the same page, there
     * isn't much to be gained by doing this across pages anyway.
     *
     * Skip this if we're taking a full-page image of the new page, as we
     * don't include the new tuple in the WAL record in that case.  Also
     * disable if effective_wal_level='logical', as logical decoding needs to
     * be able to read the new tuple in whole from the WAL record alone.
     */
    if oldbuf == newbuf && !need_tuple_data && !XLogCheckBufferNeedsBackup(newbuf) {
        let oldp: *mut c_char =
            ((*oldtup).t_data as *mut c_char).wrapping_add((*(*oldtup).t_data).t_hoff as usize);
        let newp: *mut c_char =
            ((*newtup).t_data as *mut c_char).wrapping_add((*(*newtup).t_data).t_hoff as usize);
        /* uint32 - int is computed in uint32, then assigned to int */
        let oldlen: c_int = (*oldtup)
            .t_len
            .wrapping_sub((*(*oldtup).t_data).t_hoff as uint32)
            as c_int;
        let newlen: c_int = (*newtup)
            .t_len
            .wrapping_sub((*(*newtup).t_data).t_hoff as uint32)
            as c_int;

        /* Check for common prefix between old and new tuple */
        prefixlen = 0;
        while (prefixlen as c_int) < Min(oldlen, newlen) {
            if *newp.wrapping_offset(prefixlen as isize)
                != *oldp.wrapping_offset(prefixlen as isize)
            {
                break;
            }
            prefixlen += 1;
        }

        /*
         * Storing the length of the prefix takes 2 bytes, so we need to save
         * at least 3 bytes or there's no point.
         */
        if prefixlen < 3 {
            prefixlen = 0;
        }

        /* Same for suffix */
        suffixlen = 0;
        while (suffixlen as c_int) < Min(oldlen, newlen).wrapping_sub(prefixlen as c_int) {
            if *newp
                .wrapping_offset(newlen.wrapping_sub(suffixlen as c_int).wrapping_sub(1) as isize)
                != *oldp.wrapping_offset(
                    oldlen.wrapping_sub(suffixlen as c_int).wrapping_sub(1) as isize
                )
            {
                break;
            }
            suffixlen += 1;
        }
        if suffixlen < 3 {
            suffixlen = 0;
        }
    }

    /* Prepare main WAL data chain */
    xlrec.flags = 0;
    if all_visible_cleared {
        xlrec.flags |= XLH_UPDATE_OLD_ALL_VISIBLE_CLEARED as uint8;
    }
    if new_all_visible_cleared {
        xlrec.flags |= XLH_UPDATE_NEW_ALL_VISIBLE_CLEARED as uint8;
    }
    if prefixlen > 0 {
        xlrec.flags |= XLH_UPDATE_PREFIX_FROM_OLD as uint8;
    }
    if suffixlen > 0 {
        xlrec.flags |= XLH_UPDATE_SUFFIX_FROM_OLD as uint8;
    }
    if need_tuple_data {
        xlrec.flags |= XLH_UPDATE_CONTAINS_NEW_TUPLE as uint8;
        if !old_key_tuple.is_null() {
            if (*(*reln).rd_rel).relreplident == REPLICA_IDENTITY_FULL as c_char {
                xlrec.flags |= XLH_UPDATE_CONTAINS_OLD_TUPLE as uint8;
            } else {
                xlrec.flags |= XLH_UPDATE_CONTAINS_OLD_KEY as uint8;
            }
        }
    }

    /* If new tuple is the single and first tuple on page... */
    if ItemPointerGetOffsetNumber(&raw const (*newtup).t_self) == FirstOffsetNumber
        && PageGetMaxOffsetNumber(page) == FirstOffsetNumber
    {
        info |= XLOG_HEAP_INIT_PAGE as uint8;
        init = true;
    } else {
        init = false;
    }

    /* Prepare WAL data for the old page */
    xlrec.old_offnum = ItemPointerGetOffsetNumber(&raw const (*oldtup).t_self);
    xlrec.old_xmax = HeapTupleHeaderGetRawXmax((*oldtup).t_data);
    xlrec.old_infobits_set = compute_infobits(
        (*(*oldtup).t_data).t_infomask,
        (*(*oldtup).t_data).t_infomask2,
    );

    /* Prepare WAL data for the new page */
    xlrec.new_offnum = ItemPointerGetOffsetNumber(&raw const (*newtup).t_self);
    xlrec.new_xmax = HeapTupleHeaderGetRawXmax((*newtup).t_data);

    bufflags = REGBUF_STANDARD;
    if init {
        bufflags |= REGBUF_WILL_INIT;
    }
    if need_tuple_data {
        bufflags |= REGBUF_KEEP_DATA;
    }

    XLogRegisterBuffer(
        HEAP_UPDATE_BLKREF_HEAP_NEW as uint8,
        newbuf,
        bufflags as uint8,
    );
    if oldbuf != newbuf {
        XLogRegisterBuffer(
            HEAP_UPDATE_BLKREF_HEAP_OLD as uint8,
            oldbuf,
            REGBUF_STANDARD as uint8,
        );
    }

    XLogRegisterData(
        &raw const xlrec as *const c_void,
        SizeOfHeapUpdate as uint32,
    );

    /*
     * Prepare WAL data for the new tuple.
     */
    if prefixlen > 0 || suffixlen > 0 {
        if prefixlen > 0 && suffixlen > 0 {
            prefix_suffix[0] = prefixlen;
            prefix_suffix[1] = suffixlen;
            XLogRegisterBufData(
                HEAP_UPDATE_BLKREF_HEAP_NEW as uint8,
                prefix_suffix.as_ptr() as *const c_void,
                (size_of::<uint16>() * 2) as uint32,
            );
        } else if prefixlen > 0 {
            XLogRegisterBufData(
                HEAP_UPDATE_BLKREF_HEAP_NEW as uint8,
                &raw const prefixlen as *const c_void,
                size_of::<uint16>() as uint32,
            );
        } else {
            XLogRegisterBufData(
                HEAP_UPDATE_BLKREF_HEAP_NEW as uint8,
                &raw const suffixlen as *const c_void,
                size_of::<uint16>() as uint32,
            );
        }
    }

    xlhdr.t_infomask2 = (*(*newtup).t_data).t_infomask2;
    xlhdr.t_infomask = (*(*newtup).t_data).t_infomask;
    xlhdr.t_hoff = (*(*newtup).t_data).t_hoff;
    Assert!(
        SizeofHeapTupleHeader
            .wrapping_add(prefixlen as usize)
            .wrapping_add(suffixlen as usize)
            <= (*newtup).t_len as usize
    );

    /*
     * PG73FORMAT: write bitmap [+ padding] [+ oid] + data
     *
     * The 'data' doesn't include the common prefix or suffix.
     */
    XLogRegisterBufData(
        HEAP_UPDATE_BLKREF_HEAP_NEW as uint8,
        &raw const xlhdr as *const c_void,
        SizeOfHeapHeader as uint32,
    );
    if prefixlen == 0 {
        /* uint32 - size_t - int is computed in size_t, then passed as uint32 */
        XLogRegisterBufData(
            HEAP_UPDATE_BLKREF_HEAP_NEW as uint8,
            ((*newtup).t_data as *mut c_char).wrapping_add(SizeofHeapTupleHeader) as *const c_void,
            ((*newtup).t_len as usize)
                .wrapping_sub(SizeofHeapTupleHeader)
                .wrapping_sub(suffixlen as c_int as usize) as uint32,
        );
    } else {
        /*
         * Have to write the null bitmap and data after the common prefix as
         * two separate rdata entries.
         */
        /* bitmap [+ padding] [+ oid] */
        /* int - size_t is computed in size_t */
        if ((*(*newtup).t_data).t_hoff as c_int as usize).wrapping_sub(SizeofHeapTupleHeader) > 0 {
            XLogRegisterBufData(
                HEAP_UPDATE_BLKREF_HEAP_NEW as uint8,
                ((*newtup).t_data as *mut c_char).wrapping_add(SizeofHeapTupleHeader)
                    as *const c_void,
                ((*(*newtup).t_data).t_hoff as c_int as usize).wrapping_sub(SizeofHeapTupleHeader)
                    as uint32,
            );
        }

        /* data after common prefix */
        /* uint32 - int - int - int is computed in uint32 */
        XLogRegisterBufData(
            HEAP_UPDATE_BLKREF_HEAP_NEW as uint8,
            ((*newtup).t_data as *mut c_char)
                .wrapping_add((*(*newtup).t_data).t_hoff as usize)
                .wrapping_add(prefixlen as usize) as *const c_void,
            (*newtup)
                .t_len
                .wrapping_sub((*(*newtup).t_data).t_hoff as c_int as uint32)
                .wrapping_sub(prefixlen as c_int as uint32)
                .wrapping_sub(suffixlen as c_int as uint32),
        );
    }

    /* We need to log a tuple identity */
    if need_tuple_data && !old_key_tuple.is_null() {
        /* don't really need this, but its more comfy to decode */
        xlhdr_idx.t_infomask2 = (*(*old_key_tuple).t_data).t_infomask2;
        xlhdr_idx.t_infomask = (*(*old_key_tuple).t_data).t_infomask;
        xlhdr_idx.t_hoff = (*(*old_key_tuple).t_data).t_hoff;

        XLogRegisterData(
            &raw const xlhdr_idx as *const c_void,
            SizeOfHeapHeader as uint32,
        );

        /* PG73FORMAT: write bitmap [+ padding] [+ oid] + data */
        /* uint32 - size_t is computed in size_t, then passed as uint32 */
        XLogRegisterData(
            ((*old_key_tuple).t_data as *mut c_char).wrapping_add(SizeofHeapTupleHeader)
                as *const c_void,
            ((*old_key_tuple).t_len as usize).wrapping_sub(SizeofHeapTupleHeader) as uint32,
        );
    }

    /*
     * Register VM buffers. If the old and new heap pages' VM bits are on the
     * same VM page and both their VM bits were cleared, the caller passes
     * only vmbuffer_new (mirroring the heap page convention where block 0 =
     * new is always registered).
     */
    Assert!(
        (BufferIsInvalid(vmbuffer_old) && BufferIsInvalid(vmbuffer_new))
            || (vmbuffer_old != vmbuffer_new)
    );

    if BufferIsValid(vmbuffer_new) {
        XLogRegisterBuffer(HEAP_UPDATE_BLKREF_VM_NEW as uint8, vmbuffer_new, 0);
    }

    if BufferIsValid(vmbuffer_old) {
        XLogRegisterBuffer(HEAP_UPDATE_BLKREF_VM_OLD as uint8, vmbuffer_old, 0);
    }

    /* filtering by origin on a row level is much more efficient */
    XLogSetRecordFlags(XLOG_INCLUDE_ORIGIN as uint8);

    recptr = XLogInsert(RM_HEAP_ID as RmgrId, info);

    recptr
}

/*
 * Perform XLogInsert of an XLOG_HEAP2_NEW_CID record
 *
 * This is only used when effective_wal_level is logical, and only for
 * catalog tuples.
 */
unsafe fn log_heap_new_cid(relation: Relation, tup: HeapTuple) -> XLogRecPtr {
    /* uninitialized in the C; its 34 registered bytes (SizeOfHeapNewCid) are all assigned below */
    let mut xlrec: xl_heap_new_cid = zeroed();

    let recptr: XLogRecPtr;
    let hdr: HeapTupleHeader = (*tup).t_data;

    Assert!(ItemPointerIsValid(&raw const (*tup).t_self));
    Assert!((*tup).t_tableOid != InvalidOid);

    xlrec.top_xid = GetTopTransactionId();
    xlrec.target_locator = (*relation).rd_locator;
    xlrec.target_tid = (*tup).t_self;

    /*
     * If the tuple got inserted & deleted in the same TX we definitely have a
     * combo CID, set cmin and cmax.
     */
    if ((*hdr).t_infomask as c_int & HEAP_COMBOCID) != 0 {
        Assert!(((*hdr).t_infomask as c_int & HEAP_XMAX_INVALID) == 0);
        Assert!(!HeapTupleHeaderXminInvalid(hdr));
        xlrec.cmin = HeapTupleHeaderGetCmin(hdr);
        xlrec.cmax = HeapTupleHeaderGetCmax(hdr);
        xlrec.combocid = HeapTupleHeaderGetRawCommandId(hdr);
    }
    /* No combo CID, so only cmin or cmax can be set by this TX */
    else {
        /*
         * Tuple inserted.
         *
         * We need to check for LOCK ONLY because multixacts might be
         * transferred to the new tuple in case of FOR KEY SHARE updates in
         * which case there will be an xmax, although the tuple just got
         * inserted.
         */
        if ((*hdr).t_infomask as c_int & HEAP_XMAX_INVALID) != 0
            || HEAP_XMAX_IS_LOCKED_ONLY((*hdr).t_infomask)
        {
            xlrec.cmin = HeapTupleHeaderGetRawCommandId(hdr);
            xlrec.cmax = InvalidCommandId;
        }
        /* Tuple from a different tx updated or deleted. */
        else {
            xlrec.cmin = InvalidCommandId;
            xlrec.cmax = HeapTupleHeaderGetRawCommandId(hdr);
        }
        xlrec.combocid = InvalidCommandId;
    }

    /*
     * Note that we don't need to register the buffer here, because this
     * operation does not modify the page. The insert/update/delete that
     * called us certainly did, but that's WAL-logged separately.
     */
    XLogBeginInsert();
    XLogRegisterData(
        &raw const xlrec as *const c_void,
        SizeOfHeapNewCid as uint32,
    );

    /* will be looked at irrespective of origin */

    recptr = XLogInsert(RM_HEAP2_ID as RmgrId, XLOG_HEAP2_NEW_CID as uint8);

    recptr
}

/*
 * Build a heap tuple representing the configured REPLICA IDENTITY to represent
 * the old tuple in an UPDATE or DELETE.
 *
 * Returns NULL if there's no need to log an identity or if there's no suitable
 * key defined.
 *
 * Pass key_required true if any replica identity columns changed value, or if
 * any of them have any external data.  Delete must always pass true.
 *
 * *copy is set to true if the returned tuple is a modified copy rather than
 * the same tuple that was passed in.
 */
/*
 * PERF: never inlined, so that heap_delete()'s frame does not carry this
 * function's arrays of MaxHeapAttributeNumber entries (14 kB) on the path
 * that does not call it.
 */
#[inline(never)]
unsafe fn ExtractReplicaIdentity(
    relation: Relation,
    mut tp: HeapTuple,
    key_required: bool,
    copy: *mut bool,
) -> HeapTuple {
    let desc: TupleDesc = RelationGetDescr(relation);
    let replident: c_char = (*(*relation).rd_rel).relreplident;
    let idattrs: *mut Bitmapset;
    let mut key_tuple: HeapTuple;
    /* uninitialized in the C; heap_deform_tuple fills the first natts */
    let mut nulls: MaybeUninit<[bool; MaxHeapAttributeNumber as usize]> = MaybeUninit::uninit();
    /* uninitialized in the C; heap_deform_tuple fills the first natts */
    let mut values: MaybeUninit<[Datum; MaxHeapAttributeNumber as usize]> = MaybeUninit::uninit();

    *copy = false;

    if !RelationIsLogicallyLogged(relation) {
        return null_mut();
    }

    if replident == REPLICA_IDENTITY_NOTHING as c_char {
        return null_mut();
    }

    if replident == REPLICA_IDENTITY_FULL as c_char {
        /*
         * When logging the entire old tuple, it very well could contain
         * toasted columns. If so, force them to be inlined.
         */
        if HeapTupleHasExternal(tp) {
            *copy = true;
            tp = toast_flatten_tuple(tp, desc);

            /* see below */
            Assert!(!HeapTupleHeaderIsDatum((*tp).t_data));
        }
        return tp;
    }

    /* if the key isn't required and we're only logging the key, we're done */
    if !key_required {
        return null_mut();
    }

    /* find out the replica identity columns */
    idattrs = RelationGetIndexAttrBitmap(relation, INDEX_ATTR_BITMAP_IDENTITY_KEY);

    /*
     * If there's no defined replica identity columns, treat as !key_required.
     * (This case should not be reachable from heap_update, since that should
     * calculate key_required accurately.  But heap_delete just passes
     * constant true for key_required, so we can hit this case in deletes.)
     */
    if bms_is_empty(idattrs) {
        return null_mut();
    }

    /*
     * Construct a new tuple containing only the replica identity columns,
     * with nulls elsewhere.  While we're at it, assert that the replica
     * identity columns aren't null.
     */
    heap_deform_tuple(
        tp,
        desc,
        values.as_mut_ptr() as *mut Datum,
        nulls.as_mut_ptr() as *mut bool,
    );

    let mut i: c_int = 0;
    while i < (*desc).natts {
        if bms_is_member(
            i.wrapping_add(1)
                .wrapping_sub(FirstLowInvalidHeapAttributeNumber),
            idattrs,
        ) {
            Assert!(!*(nulls.as_mut_ptr() as *mut bool).wrapping_offset(i as isize));
        } else {
            *(nulls.as_mut_ptr() as *mut bool).wrapping_offset(i as isize) = true;
        }
        i += 1;
    }

    key_tuple = heap_form_tuple(
        desc,
        values.as_mut_ptr() as *const Datum,
        nulls.as_mut_ptr() as *const bool,
    );
    *copy = true;

    bms_free(idattrs);

    /*
     * If the tuple, which by here only contains indexed columns, still has
     * toasted columns, force them to be inlined. This is somewhat unlikely
     * since there's limits on the size of indexed columns, so we don't
     * duplicate toast_flatten_tuple()s functionality in the above loop over
     * the indexed columns, even if it would be more efficient.
     */
    if HeapTupleHasExternal(key_tuple) {
        let oldtup: HeapTuple = key_tuple;

        key_tuple = toast_flatten_tuple(oldtup, desc);
        heap_freetuple(oldtup);
    }

    /*
     * Because we only WAL log the tuple data itself, we don't want the tuple
     * to be marked as a versioned tuple, as we couldn't verify it due to the
     * necessary metadata not having been preserved. We also don't need it, if
     * there were a danger of the format changing, we'd be in much bigger
     * trouble.
     */
    HeapTupleHeaderClearDatum((*key_tuple).t_data);

    key_tuple
}

/*
 * HeapCheckForSerializableConflictOut
 *		We are reading a tuple.  If it's not visible, there may be a
 *		rw-conflict out with the inserter.  Otherwise, if it is visible to us
 *		but has been deleted, there may be a rw-conflict out with the deleter.
 *
 * We will determine the top level xid of the writing transaction with which
 * we may be in conflict, and ask CheckForSerializableConflictOut() to check
 * for overlap with our own transaction.
 *
 * This function should be called just about anywhere in heapam.c where a
 * tuple has been read. The caller must hold at least a shared lock on the
 * buffer, because this function might set hint bits on the tuple. There is
 * currently no known reason to call this function from an index AM.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HeapCheckForSerializableConflictOut(
    visible: bool,
    relation: Relation,
    tuple: HeapTuple,
    buffer: Buffer,
    snapshot: Snapshot,
) {
    pg_func!(HeapCheckForSerializableConflictOut);
    let mut xid: TransactionId;
    let htsvResult: HTSV_Result;

    if !CheckForSerializableConflictOutNeeded(relation, snapshot) {
        return;
    }

    /*
     * Check to see whether the tuple has been written to by a concurrent
     * transaction, either to create it not visible to us, or to delete it
     * while it is visible to us.  The "visible" bool indicates whether the
     * tuple is visible to us, while HeapTupleSatisfiesVacuum checks what else
     * is going on with it.
     *
     * In the event of a concurrently inserted tuple that also happens to have
     * been concurrently updated (by a separate transaction), the xmin of the
     * tuple will be used -- not the updater's xid.
     */
    htsvResult = HeapTupleSatisfiesVacuum(tuple, TransactionXmin, buffer);
    match htsvResult {
        HEAPTUPLE_LIVE => {
            if visible {
                return;
            }
            xid = HeapTupleHeaderGetXmin((*tuple).t_data);
        }
        HEAPTUPLE_RECENTLY_DEAD | HEAPTUPLE_DELETE_IN_PROGRESS => {
            if visible {
                xid = HeapTupleHeaderGetUpdateXid((*tuple).t_data);
            } else {
                xid = HeapTupleHeaderGetXmin((*tuple).t_data);
            }

            if TransactionIdPrecedes(xid, TransactionXmin) {
                /* This is like the HEAPTUPLE_DEAD case */
                Assert!(!visible);
                return;
            }
        }
        HEAPTUPLE_INSERT_IN_PROGRESS => {
            xid = HeapTupleHeaderGetXmin((*tuple).t_data);
        }
        HEAPTUPLE_DEAD => {
            Assert!(!visible);
            return;
        }
        _ => {
            /*
             * The only way to get to this default clause is if a new value is
             * added to the enum type without adding it to this switch
             * statement.  That's a bug, so elog.
             */
            elog!(
                ERROR,
                "unrecognized return value from HeapTupleSatisfiesVacuum: %u",
                htsvResult as c_uint
            );

            /*
             * In spite of having all enum values covered and calling elog on
             * this default, some compilers think this is a code path which
             * allows xid to be used below without initialization. Silence
             * that warning.
             */
            /* xid = InvalidTransactionId; */
        }
    }

    Assert!(TransactionIdIsValid(xid));
    Assert!(TransactionIdFollowsOrEquals(xid, TransactionXmin));

    /*
     * Find top level xid.  Bail out if xid is too early to be a conflict, or
     * if it's our own xid.
     */
    if TransactionIdEquals(xid, GetTopTransactionIdIfAny()) {
        return;
    }
    xid = SubTransGetTopmostTransaction(xid);
    if TransactionIdPrecedes(xid, TransactionXmin) {
        return;
    }

    CheckForSerializableConflictOut(relation, xid, snapshot);
}
