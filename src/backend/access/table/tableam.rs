/*----------------------------------------------------------------------
 *
 * tableam.rs
 *		Table access method routines too big to be inline functions.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/table/tableam.rs
 *
 * Ported from tableam.c.
 *
 * NOTES
 *	  Note that most functions in here are documented in tableam.h, rather than
 *	  here. That's because there's a lot of inline functions in tableam.h and
 *	  it'd be harder to understand if one constantly had to switch between files.
 *
 *----------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memset, rint};
use pg_sys::*;

pg_check_decl!(table_slot_callbacks(_));
pg_check_decl!(table_slot_create(_, _));
pg_check_decl!(table_beginscan_catalog(_, _, _));
pg_check_decl!(table_parallelscan_estimate(_, _));
pg_check_decl!(table_parallelscan_initialize(_, _, _));
pg_check_decl!(table_beginscan_parallel(_, _, _));
pg_check_decl!(table_beginscan_parallel_tidrange(_, _, _));
pg_check_decl!(table_index_fetch_tuple_check(_, _, _, _));
pg_check_decl!(table_tuple_get_latest_tid(_, _));
pg_check_decl!(simple_table_tuple_insert(_, _));
pg_check_decl!(simple_table_tuple_delete(_, _, _));
pg_check_decl!(simple_table_tuple_update(_, _, _, _, _));
pg_check_decl!(table_block_parallelscan_estimate(_));
pg_check_decl!(table_block_parallelscan_initialize(_, _));
pg_check_decl!(table_block_parallelscan_reinitialize(_, _));
pg_check_decl!(table_block_parallelscan_startblock_init(_, _, _, _, _));
pg_check_decl!(table_block_parallelscan_nextpage(_, _, _));
pg_check_decl!(table_block_relation_size(_, _));
pg_check_decl!(table_block_relation_estimate_size(_, _, _, _, _, _, _));

/*
 * Constants to control the behavior of block allocation to parallel workers
 * during a parallel seqscan.  Technically these values do not need to be
 * powers of 2, but having them as powers of 2 makes the math more optimal
 * and makes the ramp-down stepping more even.
 */

/* The number of I/O chunks we try to break a parallel seqscan down into */
const PARALLEL_SEQSCAN_NCHUNKS: c_int = 2048;
/* Ramp down size of allocations when we've only this number of chunks left */
const PARALLEL_SEQSCAN_RAMPDOWN_CHUNKS: c_int = 64;
/* Cap the size of parallel I/O chunks to this number of blocks */
const PARALLEL_SEQSCAN_MAX_CHUNK_SIZE: c_int = 8192;

/* GUC variables */
#[unsafe(no_mangle)]
pub static mut default_table_access_method: *mut c_char =
    DEFAULT_TABLE_ACCESS_METHOD.as_ptr().cast_mut();
#[unsafe(no_mangle)]
pub static mut synchronize_seqscans: bool = true;

/* ----------------------------------------------------------------------------
 * Slot functions.
 * ----------------------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_slot_callbacks(relation: Relation) -> *const TupleTableSlotOps {
    let tts_cb: *const TupleTableSlotOps;

    if !(*relation).rd_tableam.is_null() {
        tts_cb = (*(*relation).rd_tableam).slot_callbacks.unwrap_unchecked()(relation);
    } else if (*(*relation).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
        /*
         * Historically FDWs expect to store heap tuples in slots. Continue
         * handing them one, to make it less painful to adapt FDWs to new
         * versions. The cost of a heap slot over a virtual slot is pretty
         * small.
         */
        tts_cb = &raw const TTSOpsHeapTuple;
    } else {
        /*
         * These need to be supported, as some parts of the code (like COPY)
         * need to create slots for such relations too. It seems better to
         * centralize the knowledge that a heap slot is the right thing in
         * that case here.
         */
        Assert!(
            (*(*relation).rd_rel).relkind == RELKIND_VIEW as c_char
                || (*(*relation).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char
        );
        tts_cb = &raw const TTSOpsVirtual;
    }

    tts_cb
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_slot_create(
    relation: Relation,
    reglist: *mut *mut List,
) -> *mut TupleTableSlot {
    let tts_cb: *const TupleTableSlotOps;
    let slot: *mut TupleTableSlot;

    tts_cb = table_slot_callbacks(relation);
    slot = MakeSingleTupleTableSlot(RelationGetDescr(relation), tts_cb);

    if !reglist.is_null() {
        *reglist = lappend(*reglist, slot as *mut c_void);
    }

    slot
}

/* ----------------------------------------------------------------------------
 * Table scan functions.
 * ----------------------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_beginscan_catalog(
    relation: Relation,
    nkeys: c_int,
    key: *mut ScanKeyData,
) -> TableScanDesc {
    let flags: uint32 =
        (SO_TYPE_SEQSCAN | SO_ALLOW_STRAT | SO_ALLOW_SYNC | SO_ALLOW_PAGEMODE | SO_TEMP_SNAPSHOT)
            as uint32;
    let relid: Oid = RelationGetRelid(relation);
    let snapshot: Snapshot = RegisterSnapshot(GetCatalogSnapshot(relid));

    table_beginscan_common(
        relation,
        snapshot,
        nkeys,
        key,
        null_mut(),
        flags,
        SO_NONE as uint32,
    )
}

/* ----------------------------------------------------------------------------
 * Parallel table scan related functions.
 * ----------------------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_parallelscan_estimate(rel: Relation, snapshot: Snapshot) -> Size {
    let mut sz: Size = 0;

    if IsMVCCSnapshot(snapshot) {
        sz = add_size(sz, EstimateSnapshotSpace(snapshot));
    } else {
        Assert!(snapshot == SnapshotAny());
    }

    sz = add_size(
        sz,
        (*(*rel).rd_tableam)
            .parallelscan_estimate
            .unwrap_unchecked()(rel),
    );

    sz
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_parallelscan_initialize(
    rel: Relation,
    pscan: ParallelTableScanDesc,
    snapshot: Snapshot,
) {
    let snapshot_off: Size = (*(*rel).rd_tableam)
        .parallelscan_initialize
        .unwrap_unchecked()(rel, pscan);

    (*pscan).phs_snapshot_off = snapshot_off;

    if IsMVCCSnapshot(snapshot) {
        SerializeSnapshot(
            snapshot,
            (pscan as *mut c_char).wrapping_add((*pscan).phs_snapshot_off),
        );
        (*pscan).phs_snapshot_any = false;
    } else {
        Assert!(snapshot == SnapshotAny());
        (*pscan).phs_snapshot_any = true;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_beginscan_parallel(
    relation: Relation,
    pscan: ParallelTableScanDesc,
    flags: uint32,
) -> TableScanDesc {
    let snapshot: Snapshot;
    let mut internal_flags: uint32 =
        (SO_TYPE_SEQSCAN | SO_ALLOW_STRAT | SO_ALLOW_SYNC | SO_ALLOW_PAGEMODE) as uint32;

    Assert!(RelFileLocatorEquals(
        (*relation).rd_locator,
        (*pscan).phs_locator
    ));

    if !(*pscan).phs_snapshot_any {
        /* Snapshot was serialized -- restore it */
        snapshot = RestoreSnapshot((pscan as *mut c_char).wrapping_add((*pscan).phs_snapshot_off));
        RegisterSnapshot(snapshot);
        internal_flags |= SO_TEMP_SNAPSHOT as uint32;
    } else {
        /* SnapshotAny passed by caller (not serialized) */
        snapshot = SnapshotAny();
    }

    table_beginscan_common(
        relation,
        snapshot,
        0,
        null_mut(),
        pscan,
        internal_flags,
        flags,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_beginscan_parallel_tidrange(
    relation: Relation,
    pscan: ParallelTableScanDesc,
    flags: uint32,
) -> TableScanDesc {
    let snapshot: Snapshot;
    let sscan: TableScanDesc;
    let mut internal_flags: uint32 = (SO_TYPE_TIDRANGESCAN | SO_ALLOW_PAGEMODE) as uint32;

    Assert!(RelFileLocatorEquals(
        (*relation).rd_locator,
        (*pscan).phs_locator
    ));

    /* disable syncscan in parallel tid range scan. */
    (*pscan).phs_syncscan = false;

    if !(*pscan).phs_snapshot_any {
        /* Snapshot was serialized -- restore it */
        snapshot = RestoreSnapshot((pscan as *mut c_char).wrapping_add((*pscan).phs_snapshot_off));
        RegisterSnapshot(snapshot);
        internal_flags |= SO_TEMP_SNAPSHOT as uint32;
    } else {
        /* SnapshotAny passed by caller (not serialized) */
        snapshot = SnapshotAny();
    }

    sscan = table_beginscan_common(
        relation,
        snapshot,
        0,
        null_mut(),
        pscan,
        internal_flags,
        flags,
    );
    sscan
}

/* ----------------------------------------------------------------------------
 * Index scan related functions.
 * ----------------------------------------------------------------------------
 */

/*
 * To perform that check simply start an index scan, create the necessary
 * slot, do the heap lookup, and shut everything down again. This could be
 * optimized, but is unlikely to matter from a performance POV. If there
 * frequently are live index pointers also matching a unique index key, the
 * CPU overhead of this routine is unlikely to matter.
 *
 * Note that *tid may be modified when we return true if the AM supports
 * storing multiple row versions reachable via a single index entry (like
 * heap's HOT).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_index_fetch_tuple_check(
    rel: Relation,
    tid: ItemPointer,
    snapshot: Snapshot,
    all_dead: *mut bool,
) -> bool {
    let scan: *mut IndexFetchTableData;
    let slot: *mut TupleTableSlot;
    let mut call_again: bool = false;
    let found: bool;

    slot = table_slot_create(rel, null_mut());
    scan = table_index_fetch_begin(rel, SO_NONE as uint32);
    found = table_index_fetch_tuple(scan, tid, snapshot, slot, &raw mut call_again, all_dead);
    table_index_fetch_end(scan);
    ExecDropSingleTupleTableSlot(slot);

    found
}

/* ------------------------------------------------------------------------
 * Functions for non-modifying operations on individual tuples
 * ------------------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_tuple_get_latest_tid(scan: TableScanDesc, tid: ItemPointer) {
    pg_func!(table_tuple_get_latest_tid);
    let rel: Relation = (*scan).rs_rd;
    let tableam: *const TableAmRoutine = (*rel).rd_tableam;

    /*
     * Since this can be called with user-supplied TID, don't trust the input
     * too much.
     */
    if !(*tableam).tuple_tid_valid.unwrap_unchecked()(scan, tid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "tid (%u, %u) is not valid for relation \"%s\"",
                ItemPointerGetBlockNumberNoCheck(tid),
                ItemPointerGetOffsetNumberNoCheck(tid) as c_uint,
                RelationGetRelationName(rel)
            )
        );
    }

    (*tableam).tuple_get_latest_tid.unwrap_unchecked()(scan, tid);
}

/* ----------------------------------------------------------------------------
 * Functions to make modifications a bit simpler.
 * ----------------------------------------------------------------------------
 */

/*
 * simple_table_tuple_insert - insert a tuple
 *
 * Currently, this routine differs from table_tuple_insert only in supplying a
 * default command ID and not allowing access to the speedup options.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn simple_table_tuple_insert(rel: Relation, slot: *mut TupleTableSlot) {
    table_tuple_insert(rel, slot, GetCurrentCommandId(true), 0, null_mut());
}

/*
 * simple_table_tuple_delete - delete a tuple
 *
 * This routine may be used to delete a tuple when concurrent updates of
 * the target tuple are not expected (for example, because we have a lock
 * on the relation associated with the tuple).  Any failure is reported
 * via ereport().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn simple_table_tuple_delete(
    rel: Relation,
    tid: ItemPointer,
    snapshot: Snapshot,
) {
    pg_func!(simple_table_tuple_delete);
    let result: TM_Result;
    let mut tmfd: MaybeUninit<TM_FailureData> = MaybeUninit::uninit();

    result = table_tuple_delete(
        rel,
        tid,
        GetCurrentCommandId(true),
        0,
        snapshot,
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
            elog!(ERROR, "unrecognized table_tuple_delete status: %u", result);
        }
    }
}

/*
 * simple_table_tuple_update - replace a tuple
 *
 * This routine may be used to update a tuple when concurrent updates of
 * the target tuple are not expected (for example, because we have a lock
 * on the relation associated with the tuple).  Any failure is reported
 * via ereport().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn simple_table_tuple_update(
    rel: Relation,
    otid: ItemPointer,
    slot: *mut TupleTableSlot,
    snapshot: Snapshot,
    update_indexes: *mut TU_UpdateIndexes,
) {
    pg_func!(simple_table_tuple_update);
    let result: TM_Result;
    let mut tmfd: MaybeUninit<TM_FailureData> = MaybeUninit::uninit();
    let mut lockmode: MaybeUninit<LockTupleMode> = MaybeUninit::uninit();

    result = table_tuple_update(
        rel,
        otid,
        slot,
        GetCurrentCommandId(true),
        0,
        snapshot,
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
            elog!(ERROR, "unrecognized table_tuple_update status: %u", result);
        }
    }
}

/* ----------------------------------------------------------------------------
 * Helper functions to implement parallel scans for block oriented AMs.
 * ----------------------------------------------------------------------------
 */

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn table_block_parallelscan_estimate(rel: Relation) -> Size {
    size_of::<ParallelBlockTableScanDescData>()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_block_parallelscan_initialize(
    rel: Relation,
    pscan: ParallelTableScanDesc,
) -> Size {
    let bpscan: ParallelBlockTableScanDesc = pscan as ParallelBlockTableScanDesc;

    (*bpscan).base.phs_locator = (*rel).rd_locator;
    (*bpscan).phs_nblocks = RelationGetNumberOfBlocks(rel);
    /* compare phs_syncscan initialization to similar logic in initscan */
    (*bpscan).base.phs_syncscan = synchronize_seqscans
        && !RelationUsesLocalBuffers(rel)
        && (*bpscan).phs_nblocks > (NBuffers / 4) as BlockNumber;
    SpinLockInit(&raw mut (*bpscan).phs_mutex);
    (*bpscan).phs_startblock = InvalidBlockNumber;
    (*bpscan).phs_numblock = InvalidBlockNumber;
    pg_atomic_init_u64(&raw mut (*bpscan).phs_nallocated, 0);

    size_of::<ParallelBlockTableScanDescData>()
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn table_block_parallelscan_reinitialize(
    rel: Relation,
    pscan: ParallelTableScanDesc,
) {
    let bpscan: ParallelBlockTableScanDesc = pscan as ParallelBlockTableScanDesc;

    /*
     * Reset the start block and block limit too.  These are set by the first
     * participant to call table_block_parallelscan_startblock_init(), and a
     * rescan may want to scan a different range of blocks, e.g. a TID Range
     * Scan with different TID bounds.
     */
    SpinLockAcquire(&raw mut (*bpscan).phs_mutex);
    (*bpscan).phs_startblock = InvalidBlockNumber;
    (*bpscan).phs_numblock = InvalidBlockNumber;
    SpinLockRelease(&raw mut (*bpscan).phs_mutex);

    pg_atomic_write_u64(&raw mut (*bpscan).phs_nallocated, 0);
}

/*
 * find and set the scan's startblock
 *
 * Determine where the parallel seq scan should start.  This function may be
 * called many times, once by each parallel worker.  We must be careful only
 * to set the phs_startblock and phs_numblock fields once.
 *
 * Callers may optionally specify a non-InvalidBlockNumber value for
 * 'startblock' to force the scan to start at the given page.  Likewise,
 * 'numblocks' can be specified as a non-InvalidBlockNumber to limit the
 * number of blocks to scan to that many blocks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_block_parallelscan_startblock_init(
    rel: Relation,
    pbscanwork: ParallelBlockTableScanWorker,
    pbscan: ParallelBlockTableScanDesc,
    startblock: BlockNumber,
    numblocks: BlockNumber,
) {
    const _: () = assert!(
        MaxBlockNumber <= 0xFFFFFFFE,
        "pg_nextpower2_32 may be too small for non-standard BlockNumber width"
    );

    let mut sync_startpage: BlockNumber = InvalidBlockNumber;
    let scan_nblocks: BlockNumber;

    /* Reset the state we use for controlling allocation size. */
    memset(
        pbscanwork as *mut c_void,
        0,
        size_of::<ParallelBlockTableScanWorkerData>(),
    );

    /* retry: */
    loop {
        /* Grab the spinlock. */
        SpinLockAcquire(&raw mut (*pbscan).phs_mutex);

        /*
         * When the caller specified a limit on the number of blocks to scan, set
         * that in the ParallelBlockTableScanDesc, if it's not been done by
         * another worker already.
         */
        if numblocks != InvalidBlockNumber && (*pbscan).phs_numblock == InvalidBlockNumber {
            (*pbscan).phs_numblock = numblocks;
        }

        /*
         * If the scan's phs_startblock has not yet been initialized, we must do
         * so now.  If a startblock was specified, start there, otherwise if this
         * is not a synchronized scan, we just start at block 0, but if it is a
         * synchronized scan, we must get the starting position from the
         * synchronized scan machinery.  We can't hold the spinlock while doing
         * that, though, so release the spinlock, get the information we need, and
         * retry.  If nobody else has initialized the scan in the meantime, we'll
         * fill in the value we fetched on the second time through.
         */
        if (*pbscan).phs_startblock == InvalidBlockNumber {
            if startblock != InvalidBlockNumber {
                (*pbscan).phs_startblock = startblock;
            } else if !(*pbscan).base.phs_syncscan {
                (*pbscan).phs_startblock = 0;
            } else if sync_startpage != InvalidBlockNumber {
                (*pbscan).phs_startblock = sync_startpage;
            } else {
                SpinLockRelease(&raw mut (*pbscan).phs_mutex);
                sync_startpage = ss_get_location(rel, (*pbscan).phs_nblocks);
                continue; /* goto retry */
            }
        }
        break;
    }
    SpinLockRelease(&raw mut (*pbscan).phs_mutex);

    /*
     * Figure out how many blocks we're going to scan; either all of them, or
     * just phs_numblock's worth, if a limit has been imposed.
     */
    if (*pbscan).phs_numblock == InvalidBlockNumber {
        scan_nblocks = (*pbscan).phs_nblocks;
    } else {
        scan_nblocks = (*pbscan).phs_numblock;
    }

    /*
     * We determine the chunk size based on scan_nblocks.  First we split
     * scan_nblocks into PARALLEL_SEQSCAN_NCHUNKS chunks then we calculate the
     * next highest power of 2 number of the result.  This means we split the
     * blocks we're scanning into somewhere between PARALLEL_SEQSCAN_NCHUNKS
     * and PARALLEL_SEQSCAN_NCHUNKS / 2 chunks.
     */
    (*pbscanwork).phsw_chunk_size = pg_nextpower2_32(Max::<uint32>(
        scan_nblocks / PARALLEL_SEQSCAN_NCHUNKS as uint32,
        1,
    ));

    /*
     * Ensure we don't go over the maximum chunk size with larger tables. This
     * means we may get much more than PARALLEL_SEQSCAN_NCHUNKS for larger
     * tables.  Too large a chunk size has been shown to be detrimental to
     * sequential scan performance.
     */
    (*pbscanwork).phsw_chunk_size = Min::<uint32>(
        (*pbscanwork).phsw_chunk_size,
        PARALLEL_SEQSCAN_MAX_CHUNK_SIZE as uint32,
    );
}

/*
 * get the next page to scan
 *
 * Get the next page to scan.  Even if there are no pages left to scan,
 * another backend could have grabbed a page to scan and not yet finished
 * looking at it, so it doesn't follow that the scan is done when the first
 * backend gets an InvalidBlockNumber return.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_block_parallelscan_nextpage(
    rel: Relation,
    pbscanwork: ParallelBlockTableScanWorker,
    pbscan: ParallelBlockTableScanDesc,
) -> BlockNumber {
    let scan_nblocks: BlockNumber;
    let page: BlockNumber;
    let nallocated: uint64;

    /*
     * The logic below allocates block numbers out to parallel workers in a
     * way that each worker will receive a set of consecutive block numbers to
     * scan.  Earlier versions of this would allocate the next highest block
     * number to the next worker to call this function.  This would generally
     * result in workers never receiving consecutive block numbers.  Some
     * operating systems would not detect the sequential I/O pattern due to
     * each backend being a different process which could result in poor
     * performance due to inefficient or no readahead.  To work around this
     * issue, we now allocate a range of block numbers for each worker and
     * when they come back for another block, we give them the next one in
     * that range until the range is complete.  When the worker completes the
     * range of blocks we then allocate another range for it and return the
     * first block number from that range.
     *
     * Here we name these ranges of blocks "chunks".  The initial size of
     * these chunks is determined in table_block_parallelscan_startblock_init
     * based on the number of blocks to scan.  Towards the end of the scan, we
     * start making reductions in the size of the chunks in order to attempt
     * to divide the remaining work over all the workers as evenly as
     * possible.
     *
     * Here pbscanwork is local worker memory.  phsw_chunk_remaining tracks
     * the number of blocks remaining in the chunk.  When that reaches 0 then
     * we must allocate a new chunk for the worker.
     *
     * phs_nallocated tracks how many blocks have been allocated to workers
     * already.  When phs_nallocated >= rs_nblocks, all blocks have been
     * allocated.
     *
     * Because we use an atomic fetch-and-add to fetch the current value, the
     * phs_nallocated counter will exceed rs_nblocks, because workers will
     * still increment the value, when they try to allocate the next block but
     * all blocks have been allocated already. The counter must be 64 bits
     * wide because of that, to avoid wrapping around when scan_nblocks is
     * close to 2^32.
     *
     * The actual block to return is calculated by adding the counter to the
     * starting block number, modulo phs_nblocks.
     */

    /* First, figure out how many blocks we're planning on scanning */
    if (*pbscan).phs_numblock == InvalidBlockNumber {
        scan_nblocks = (*pbscan).phs_nblocks;
    } else {
        scan_nblocks = (*pbscan).phs_numblock;
    }

    /*
     * Now check if we have any remaining blocks in a previous chunk for this
     * worker.  We must consume all of the blocks from that before we allocate
     * a new chunk to the worker.
     */
    if (*pbscanwork).phsw_chunk_remaining > 0 {
        /*
         * Give them the next block in the range and update the remaining
         * number of blocks.
         */
        (*pbscanwork).phsw_nallocated = (*pbscanwork).phsw_nallocated.wrapping_add(1);
        nallocated = (*pbscanwork).phsw_nallocated;
        /* phsw_chunk_remaining > 0, so this cannot wrap */
        (*pbscanwork).phsw_chunk_remaining -= 1;
    } else {
        /*
         * When we've only got PARALLEL_SEQSCAN_RAMPDOWN_CHUNKS chunks
         * remaining in the scan, we half the chunk size.  Since we reduce the
         * chunk size here, we'll hit this again after doing
         * PARALLEL_SEQSCAN_RAMPDOWN_CHUNKS at the new size.  After a few
         * iterations of this, we'll end up doing the last few blocks with the
         * chunk size set to 1.
         */
        /*
         * The subtraction and the multiplication are in uint32 and wrap when
         * the chunks left are fewer than the ramp-down count; the uint32
         * result is converted to uint64 for the comparison.
         */
        if (*pbscanwork).phsw_chunk_size > 1
            && (*pbscanwork).phsw_nallocated
                > scan_nblocks.wrapping_sub(
                    (*pbscanwork)
                        .phsw_chunk_size
                        .wrapping_mul(PARALLEL_SEQSCAN_RAMPDOWN_CHUNKS as uint32),
                ) as uint64
        {
            (*pbscanwork).phsw_chunk_size >>= 1;
        }

        (*pbscanwork).phsw_nallocated = pg_atomic_fetch_add_u64(
            &raw mut (*pbscan).phs_nallocated,
            (*pbscanwork).phsw_chunk_size as int64,
        );
        nallocated = (*pbscanwork).phsw_nallocated;

        /*
         * Set the remaining number of blocks in this chunk so that subsequent
         * calls from this worker continue on with this chunk until it's done.
         */
        (*pbscanwork).phsw_chunk_remaining = (*pbscanwork).phsw_chunk_size.wrapping_sub(1);
    }

    /* Check if we've run out of blocks to scan */
    if nallocated >= scan_nblocks as uint64 {
        page = InvalidBlockNumber; /* all blocks have been allocated */
    } else {
        /*
         * nallocated < scan_nblocks < 2^32, so the sum cannot wrap; the
         * modulo is computed in uint64 and the result is below phs_nblocks.
         *
         * phs_nblocks is not zero here for any core caller: the branch
         * needs nallocated < scan_nblocks, and with phs_nblocks == 0 that
         * takes a non-zero phs_numblock, which only heap_setscanlimits()
         * sets; heap_set_tidrange() returns before calling it when the
         * relation has no blocks, and the index builds that call it do not
         * run parallel scans through here.  Zero is undefined in the C (a
         * trap on x86-64, 0 on arm64) and would panic here; only a table
         * access method outside core could pass it.
         */
        page = ((nallocated + (*pbscan).phs_startblock as uint64) % (*pbscan).phs_nblocks as uint64)
            as BlockNumber;
    }

    /*
     * Report scan location.  Normally, we report the current page number.
     * When we reach the end of the scan, though, we report the starting page,
     * not the ending page, just so the starting positions for later scans
     * doesn't slew backwards.  We only report the position at the end of the
     * scan once, though: subsequent callers will report nothing.
     */
    if (*pbscan).base.phs_syncscan {
        if page != InvalidBlockNumber {
            ss_report_location(rel, page);
        } else if nallocated == (*pbscan).phs_nblocks as uint64 {
            ss_report_location(rel, (*pbscan).phs_startblock);
        }
    }

    page
}

/* ----------------------------------------------------------------------------
 * Helper functions to implement relation sizing for block oriented AMs.
 * ----------------------------------------------------------------------------
 */

/*
 * table_block_relation_size
 *
 * If a table AM uses the various relation forks as the sole place where data
 * is stored, and if it uses them in the expected manner (e.g. the actual data
 * is in the main fork rather than some other), it can use this implementation
 * of the relation_size callback rather than implementing its own.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_block_relation_size(
    rel: Relation,
    forkNumber: ForkNumber,
) -> uint64 {
    let mut nblocks: uint64 = 0;

    /* InvalidForkNumber indicates returning the size for all forks */
    if forkNumber == InvalidForkNumber {
        let mut i: c_int = 0;
        while i < MAX_FORKNUM as c_int {
            /* at most MAX_FORKNUM sums of 32-bit block counts: cannot wrap */
            nblocks += smgrnblocks(RelationGetSmgr(rel), i as ForkNumber) as uint64;
            i += 1;
        }
    } else {
        nblocks = smgrnblocks(RelationGetSmgr(rel), forkNumber) as uint64;
    }

    /* below 2^34 blocks times BLCKSZ: cannot wrap */
    nblocks * BLCKSZ as uint64
}

/*
 * table_block_relation_estimate_size
 *
 * This function can't be directly used as the implementation of the
 * relation_estimate_size callback, because it has a few additional parameters.
 * Instead, it is intended to be used as a helper function; the caller can
 * pass through the arguments to its relation_estimate_size function plus the
 * additional values required here.
 *
 * overhead_bytes_per_tuple should contain the approximate number of bytes
 * of storage required to store a tuple above and beyond what is required for
 * the tuple data proper. Typically, this would include things like the
 * size of the tuple header and item pointer. This is only used for query
 * planning, so a table AM where the value is not constant could choose to
 * pass a "best guess".
 *
 * usable_bytes_per_page should contain the approximate number of bytes per
 * page usable for tuple data, excluding the page header and any anticipated
 * special space.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_block_relation_estimate_size(
    rel: Relation,
    attr_widths: *mut int32,
    pages: *mut BlockNumber,
    tuples: *mut f64,
    allvisfrac: *mut f64,
    overhead_bytes_per_tuple: Size,
    usable_bytes_per_page: Size,
) {
    let mut curpages: BlockNumber;
    let relpages: BlockNumber;
    let reltuples: f64;
    let relallvisible: BlockNumber;
    let mut density: f64;

    /* it should have storage, so we can call the smgr */
    curpages = RelationGetNumberOfBlocks(rel);

    /* coerce values in pg_class to more desirable types */
    relpages = (*(*rel).rd_rel).relpages as BlockNumber;
    reltuples = (*(*rel).rd_rel).reltuples as f64;
    relallvisible = (*(*rel).rd_rel).relallvisible as BlockNumber;

    /*
     * HACK: if the relation has never yet been vacuumed, use a minimum size
     * estimate of 10 pages.  The idea here is to avoid assuming a
     * newly-created table is really small, even if it currently is, because
     * that may not be true once some data gets loaded into it.  Once a vacuum
     * or analyze cycle has been done on it, it's more reasonable to believe
     * the size is somewhat stable.
     *
     * (Note that this is only an issue if the plan gets cached and used again
     * after the table has been filled.  What we're trying to avoid is using a
     * nestloop-type plan on a table that has grown substantially since the
     * plan was made.  Normally, autovacuum/autoanalyze will occur once enough
     * inserts have happened and cause cached-plan invalidation; but that
     * doesn't happen instantaneously, and it won't happen at all for cases
     * such as temporary tables.)
     *
     * We test "never vacuumed" by seeing whether reltuples < 0.
     *
     * If the table has inheritance children, we don't apply this heuristic.
     * Totally empty parent tables are quite common, so we should be willing
     * to believe that they are empty.
     */
    if curpages < 10 && reltuples < 0.0 && !(*(*rel).rd_rel).relhassubclass {
        curpages = 10;
    }

    /* report estimated # pages */
    *pages = curpages;
    /* quick exit if rel is clearly empty */
    if curpages == 0 {
        *tuples = 0.0;
        *allvisfrac = 0.0;
        return;
    }

    /* estimate number of tuples from previous tuple density */
    if reltuples >= 0.0 && relpages > 0 {
        density = reltuples / relpages as f64;
    } else {
        /*
         * When we have no data because the relation was never yet vacuumed,
         * estimate tuple width from attribute datatypes.  We assume here that
         * the pages are completely full, which is OK for tables but is
         * probably an overestimate for indexes.  Fortunately
         * get_relation_info() can clamp the overestimate to the parent
         * table's size.
         *
         * Note: this code intentionally disregards alignment considerations,
         * because (a) that would be gilding the lily considering how crude
         * the estimate is, (b) it creates platform dependencies in the
         * default plans which are kind of a headache for regression testing,
         * and (c) different table AMs might use different padding schemes.
         */
        let mut tuple_width: int32;
        let fillfactor: c_int;

        /*
         * Without reltuples/relpages, we also need to consider fillfactor.
         * The other branch considers it implicitly by calculating density
         * from actual relpages/reltuples statistics.
         */
        fillfactor = RelationGetFillFactor(rel, HEAP_DEFAULT_FILLFACTOR as c_int);

        tuple_width = get_rel_data_width(rel, attr_widths);
        /* int32 += size_t: computed in size_t, converted back to int32 */
        tuple_width = (tuple_width as Size).wrapping_add(overhead_bytes_per_tuple) as int32;
        /* note: integer division is intentional here */
        /*
         * All in size_t: fillfactor and tuple_width are converted to it; the
         * quotient is converted to double.
         *
         * tuple_width is not zero for any core caller: get_rel_data_width()
         * is at least 0 and heap passes an overhead of 28 bytes.  Zero is
         * undefined in the C (a trap on x86-64, 0 on arm64) and would panic
         * here; only a table access method outside core that passes no
         * overhead for a relation without columns could reach it.
         */
        density = (usable_bytes_per_page.wrapping_mul(fillfactor as Size)
            / 100
            / tuple_width as Size) as f64;
        /* There's at least one row on the page, even with low fillfactor. */
        density = clamp_row_est(density);
    }
    *tuples = rint(density * curpages as f64);

    /*
     * We use relallvisible as-is, rather than scaling it up like we do for
     * the pages and tuples counts, on the theory that any pages added since
     * the last VACUUM are most likely not marked all-visible.  But costsize.c
     * wants it converted to a fraction.
     */
    if relallvisible == 0 || curpages == 0 {
        /* curpages <= 0 in the C: curpages is unsigned */
        *allvisfrac = 0.0;
    } else if relallvisible as f64 >= curpages as f64 {
        *allvisfrac = 1.0;
    } else {
        *allvisfrac = relallvisible as f64 / curpages as f64;
    }
}
