/*-------------------------------------------------------------------------
 *
 * spginsert.rs
 *	  Externally visible index creation/insertion routines
 *
 * All the actual insertion logic is in spgdoinsert.c.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/spgist/spginsert.rs
 *
 * Ported from spginsert.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_double, c_void};
use core::mem::{MaybeUninit, zeroed};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(spgbuild(_, _, _));
pg_check_decl!(spgbuildempty(_));
pg_check_decl!(spginsert(_, _, _, _, _, _, _, _));

#[repr(C)]
struct SpGistBuildState {
    spgstate: SpGistState, /* SPGiST's working state */
    indtuples: int64,      /* total number of tuples indexed */
    tmpCtx: MemoryContext, /* per-tuple temporary context */
}

/* sizeof and offsetof from the C (64-bit) */
const _: () = assert!(core::mem::size_of::<SpGistBuildState>() == 112);
const _: () = assert!(core::mem::offset_of!(SpGistBuildState, indtuples) == 96);
const _: () = assert!(core::mem::offset_of!(SpGistBuildState, tmpCtx) == 104);

/* Callback to process one heap tuple during table_index_build_scan */
unsafe extern "C" fn spgistBuildCallback(
    index: Relation,
    tid: ItemPointer,
    values: *mut Datum,
    isnull: *mut bool,
    _tupleIsAlive: bool,
    state: *mut c_void,
) {
    let buildstate: *mut SpGistBuildState = state as *mut SpGistBuildState;
    let oldCtx: MemoryContext;

    /* Work in temp context, and reset it after each tuple */
    oldCtx = MemoryContextSwitchTo((*buildstate).tmpCtx);

    /*
     * Even though no concurrent insertions can be happening, we still might
     * get a buffer-locking failure due to bgwriter or checkpointer taking a
     * lock on some buffer.  So we need to be willing to retry.  We can flush
     * any temp data when retrying.
     */
    while !spgdoinsert(index, &raw mut (*buildstate).spgstate, tid, values, isnull) {
        MemoryContextReset((*buildstate).tmpCtx);
    }

    /* Update total tuple count */
    (*buildstate).indtuples = (*buildstate).indtuples.wrapping_add(1);

    MemoryContextSwitchTo(oldCtx);
    MemoryContextReset((*buildstate).tmpCtx);
}

/*
 * Build an SP-GiST index.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgbuild(
    heap: Relation,
    index: Relation,
    indexInfo: *mut IndexInfo,
) -> *mut IndexBuildResult {
    pg_func!(spgbuild);
    let result: *mut IndexBuildResult;
    let reltuples: c_double;
    let mut buildstate: SpGistBuildState = zeroed(); /* uninitialized in the C */
    let metabuffer: Buffer;
    let rootbuffer: Buffer;
    let nullbuffer: Buffer;

    if RelationGetNumberOfBlocks(index) != 0 {
        elog!(
            ERROR,
            "index \"%s\" already contains data",
            RelationGetRelationName(index)
        );
    }

    /*
     * Initialize the meta page and root pages
     */
    metabuffer = SpGistNewBuffer(index);
    rootbuffer = SpGistNewBuffer(index);
    nullbuffer = SpGistNewBuffer(index);

    Assert!(BufferGetBlockNumber(metabuffer) == SPGIST_METAPAGE_BLKNO as BlockNumber);
    Assert!(BufferGetBlockNumber(rootbuffer) == SPGIST_ROOT_BLKNO as BlockNumber);
    Assert!(BufferGetBlockNumber(nullbuffer) == SPGIST_NULL_BLKNO as BlockNumber);

    START_CRIT_SECTION();

    SpGistInitMetapage(BufferGetPage(metabuffer));
    MarkBufferDirty(metabuffer);
    SpGistInitBuffer(rootbuffer, SPGIST_LEAF as uint16);
    MarkBufferDirty(rootbuffer);
    SpGistInitBuffer(nullbuffer, (SPGIST_LEAF | SPGIST_NULLS) as uint16);
    MarkBufferDirty(nullbuffer);

    END_CRIT_SECTION();

    UnlockReleaseBuffer(metabuffer);
    UnlockReleaseBuffer(rootbuffer);
    UnlockReleaseBuffer(nullbuffer);

    /*
     * Now insert all the heap data into the index
     */
    initSpGistState(&raw mut buildstate.spgstate, index);
    buildstate.spgstate.isBuild = true;
    buildstate.indtuples = 0;

    buildstate.tmpCtx = AllocSetContextCreate(
        CurrentMemoryContext,
        c"SP-GiST build temporary context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    reltuples = table_index_build_scan(
        heap,
        index,
        indexInfo,
        true,
        true,
        Some(spgistBuildCallback),
        (&raw mut buildstate).cast::<c_void>(),
        null_mut(),
    );

    MemoryContextDelete(buildstate.tmpCtx);

    SpGistUpdateMetaPage(index);

    /*
     * We didn't write WAL records as we built the index, so if WAL-logging is
     * required, write all pages to the WAL now.
     */
    if RelationNeedsWAL(index) {
        log_newpage_range(
            index,
            MAIN_FORKNUM,
            0,
            RelationGetNumberOfBlocks(index),
            true,
        );
    }

    result = palloc0_object::<IndexBuildResult>();
    (*result).heap_tuples = reltuples;
    (*result).index_tuples = buildstate.indtuples as c_double;

    result
}

/*
 * Build an empty SPGiST index in the initialization fork
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgbuildempty(index: Relation) {
    let bulkstate: *mut BulkWriteState;
    let mut buf: BulkWriteBuffer;

    bulkstate = smgr_bulk_start_rel(index, INIT_FORKNUM);

    /* Construct metapage. */
    buf = smgr_bulk_get_buf(bulkstate);
    SpGistInitMetapage(buf as Page);
    smgr_bulk_write(bulkstate, SPGIST_METAPAGE_BLKNO as BlockNumber, buf, true);

    /* Likewise for the root page. */
    buf = smgr_bulk_get_buf(bulkstate);
    SpGistInitPage(buf as Page, SPGIST_LEAF as uint16);
    smgr_bulk_write(bulkstate, SPGIST_ROOT_BLKNO as BlockNumber, buf, true);

    /* Likewise for the null-tuples root page. */
    buf = smgr_bulk_get_buf(bulkstate);
    SpGistInitPage(buf as Page, (SPGIST_LEAF | SPGIST_NULLS) as uint16);
    smgr_bulk_write(bulkstate, SPGIST_NULL_BLKNO as BlockNumber, buf, true);

    smgr_bulk_finish(bulkstate);
}

/*
 * Insert one new tuple into an SPGiST index.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn spginsert(
    index: Relation,
    values: *mut Datum,
    isnull: *mut bool,
    ht_ctid: ItemPointer,
    _heapRel: Relation,
    _checkUnique: IndexUniqueCheck,
    _indexUnchanged: bool,
    _indexInfo: *mut IndexInfo,
) -> bool {
    let mut spgstate: MaybeUninit<SpGistState> = MaybeUninit::uninit();
    let oldCtx: MemoryContext;
    let insertCtx: MemoryContext;

    insertCtx = AllocSetContextCreate(
        CurrentMemoryContext,
        c"SP-GiST insert temporary context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    oldCtx = MemoryContextSwitchTo(insertCtx);

    initSpGistState(spgstate.as_mut_ptr(), index);

    /*
     * We might have to repeat spgdoinsert() multiple times, if conflicts
     * occur with concurrent insertions.  If so, reset the insertCtx each time
     * to avoid cumulative memory consumption.  That means we also have to
     * redo initSpGistState(), but it's cheap enough not to matter.
     */
    while !spgdoinsert(index, spgstate.as_mut_ptr(), ht_ctid, values, isnull) {
        MemoryContextReset(insertCtx);
        initSpGistState(spgstate.as_mut_ptr(), index);
    }

    SpGistUpdateMetaPage(index);

    MemoryContextSwitchTo(oldCtx);
    MemoryContextDelete(insertCtx);

    /* return false since we've not done any unique check */
    false
}
