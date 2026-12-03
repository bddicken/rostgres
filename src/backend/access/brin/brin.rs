/*
 * brin.rs
 *		Implementation of BRIN indexes for Postgres
 *
 * See src/backend/access/brin/README for details.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/brin/brin.rs
 *
 * TODO
 *		* ScalarArrayOpExpr (amsearcharray -> SK_SEARCHARRAY)
 *
 * Ported from brin.c.
 *
 * Port notes.
 *
 * BrinShared, BrinLeader, BrinBuildState, BrinInsertState and BrinOpaque
 * are the C's private structs, #[repr(C)], with compile-time size and
 * offset assertions whose numbers come from a C program compiled against
 * the oracle's headers.
 *
 * The routine table of brinhandler is a static, as in the C; the table of
 * brinoptions holds C string pointers and is a static of a #[repr(transparent)]
 * wrapper that is declared Sync.
 *
 * brinbuildCallback and brinbuildCallbackParallel are passed to the table
 * AM as IndexBuildCallbacks: private extern "C" functions.
 *
 * BRIN_elog() is ((void) 0) unless BRIN_DEBUG is defined, which
 * brin_internal.h #undefs; its calls are under #[cfg(BRIN_DEBUG)].
 * DISABLE_LEADER_PARTICIPATION, a developer-only symbol, is
 * #[cfg(DISABLE_LEADER_PARTICIPATION)].
 *
 * Block numbers (BlockNumber, uint32) are added and multiplied with
 * wrapping operations: the C's unsigned arithmetic wraps, and some of it
 * does (initialize_brin_buildstate with InvalidBlockNumber pages).
 */
#![allow(non_snake_case)]
#![allow(non_upper_case_globals)]

use core::ffi::{c_char, c_int, c_long, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::cconv::double_to_int_as_c;
use pg_sys::libc::{memcpy, memset, strlen};
use pg_sys::*;

pg_check_decl!(brinhandler(_));
pg_check_decl!(brininsert(_, _, _, _, _, _, _, _));
pg_check_decl!(brininsertcleanup(_, _));
pg_check_decl!(brinbeginscan(_, _, _));
pg_check_decl!(bringetbitmap(_, _));
pg_check_decl!(brinrescan(_, _, _, _, _));
pg_check_decl!(brinendscan(_));
pg_check_decl!(brinbuild(_, _, _));
pg_check_decl!(brinbuildempty(_));
pg_check_decl!(brinbulkdelete(_, _, _, _));
pg_check_decl!(brinvacuumcleanup(_, _));
pg_check_decl!(brinoptions(_, _));
pg_check_decl!(brin_summarize_new_values(_));
pg_check_decl!(brin_summarize_range(_));
pg_check_decl!(brin_desummarize_range(_));
pg_check_decl!(brin_build_desc(_));
pg_check_decl!(brin_free_desc(_));
pg_check_decl!(brinGetStats(_, _));
pg_check_decl!(_brin_parallel_build_main(_, _));

/* Magic numbers for parallel state sharing */
const PARALLEL_KEY_BRIN_SHARED: uint64 = 0xB000000000000001;
const PARALLEL_KEY_TUPLESORT: uint64 = 0xB000000000000002;
const PARALLEL_KEY_QUERY_TEXT: uint64 = 0xB000000000000003;
const PARALLEL_KEY_WAL_USAGE: uint64 = 0xB000000000000004;
const PARALLEL_KEY_BUFFER_USAGE: uint64 = 0xB000000000000005;

/*
 * Status for index builds performed in parallel.  This is allocated in a
 * dynamic shared memory segment.
 */
#[repr(C)]
struct BrinShared {
    /*
     * These fields are not modified during the build.  They primarily exist
     * for the benefit of worker processes that need to create state
     * corresponding to that used by the leader.
     */
    heaprelid: Oid,
    indexrelid: Oid,
    isconcurrent: bool,
    pagesPerRange: BlockNumber,
    scantuplesortstates: c_int,

    /* Query ID, for report in worker processes */
    queryid: int64,

    /*
     * workersdonecv is used to monitor the progress of workers.  All parallel
     * participants must indicate that they are done before leader can use
     * results built by the workers (and before leader can write the data into
     * the index).
     */
    workersdonecv: ConditionVariable,

    /*
     * mutex protects all fields before heapdesc.
     *
     * These fields contain status information of interest to BRIN index
     * builds that must work just the same when an index is built in parallel.
     */
    mutex: slock_t,

    /*
     * Mutable state that is maintained by workers, and reported back to
     * leader at end of the scans.
     *
     * nparticipantsdone is number of worker processes finished.
     *
     * reltuples is the total number of input heap tuples.
     *
     * indtuples is the total number of tuples that made it into the index.
     */
    nparticipantsdone: c_int,
    reltuples: f64,
    indtuples: f64,
    /*
     * ParallelTableScanDescData data follows. Can't directly embed here, as
     * implementations of the parallel table scan desc interface might need
     * stronger alignment.
     */
}

/*
 * Return pointer to a BrinShared's parallel table scan.
 *
 * c.f. shm_toc_allocate as to why BUFFERALIGN is used, rather than just
 * MAXALIGN.
 *
 * #define ParallelTableScanFromBrinShared(shared) \
 *     (ParallelTableScanDesc) ((char *) (shared) + BUFFERALIGN(sizeof(BrinShared)))
 */
#[inline(always)]
unsafe fn ParallelTableScanFromBrinShared(shared: *mut BrinShared) -> ParallelTableScanDesc {
    (shared as *mut c_char).wrapping_add(BUFFERALIGN(size_of::<BrinShared>()))
        as ParallelTableScanDesc
}

/*
 * Status for leader in parallel index build.
 */
#[repr(C)]
struct BrinLeader {
    /* parallel context itself */
    pcxt: *mut ParallelContext,

    /*
     * nparticipanttuplesorts is the exact number of worker processes
     * successfully launched, plus one leader process if it participates as a
     * worker (only DISABLE_LEADER_PARTICIPATION builds avoid leader
     * participating as a worker).
     */
    nparticipanttuplesorts: c_int,

    /*
     * Leader process convenience pointers to shared state (leader avoids TOC
     * lookups).
     *
     * brinshared is the shared state for entire build.  sharedsort is the
     * shared, tuplesort-managed state passed to each process tuplesort.
     * snapshot is the snapshot used by the scan iff an MVCC snapshot is
     * required.
     */
    brinshared: *mut BrinShared,
    sharedsort: *mut Sharedsort,
    snapshot: Snapshot,
    walusage: *mut WalUsage,
    bufferusage: *mut BufferUsage,
}

/*
 * We use a BrinBuildState during initial construction of a BRIN index.
 * The running state is kept in a BrinMemTuple.
 */
#[repr(C)]
struct BrinBuildState {
    bs_irel: Relation,
    bs_numtuples: f64,
    bs_reltuples: f64,
    bs_currentInsertBuf: Buffer,
    bs_pagesPerRange: BlockNumber,
    bs_currRangeStart: BlockNumber,
    bs_maxRangeStart: BlockNumber,
    bs_rmAccess: *mut BrinRevmap,
    bs_bdesc: *mut BrinDesc,
    bs_dtuple: *mut BrinMemTuple,

    bs_emptyTuple: *mut BrinTuple,
    bs_emptyTupleLen: Size,
    bs_context: MemoryContext,

    /*
     * bs_leader is only present when a parallel index build is performed, and
     * only in the leader process. (Actually, only the leader process has a
     * BrinBuildState.)
     */
    bs_leader: *mut BrinLeader,
    bs_worker_id: c_int,

    /*
     * The sortstate is used by workers (including the leader). It has to be
     * part of the build state, because that's the only thing passed to the
     * build callback etc.
     */
    bs_sortstate: *mut Tuplesortstate,
}

/*
 * We use a BrinInsertState to capture running state spanning multiple
 * brininsert invocations, within the same command.
 */
#[repr(C)]
struct BrinInsertState {
    bis_rmAccess: *mut BrinRevmap,
    bis_desc: *mut BrinDesc,
    bis_pages_per_range: BlockNumber,
}

/*
 * Struct used as "opaque" during index scans
 */
#[repr(C)]
struct BrinOpaque {
    bo_pagesPerRange: BlockNumber,
    bo_rmAccess: *mut BrinRevmap,
    bo_bdesc: *mut BrinDesc,
}

/* sizeof and offsetof as the C compiler gives them (oracle headers) */
const _: () = {
    assert!(size_of::<BrinShared>() == 72);
    assert!(offset_of!(BrinShared, heaprelid) == 0);
    assert!(offset_of!(BrinShared, indexrelid) == 4);
    assert!(offset_of!(BrinShared, isconcurrent) == 8);
    assert!(offset_of!(BrinShared, pagesPerRange) == 12);
    assert!(offset_of!(BrinShared, scantuplesortstates) == 16);
    assert!(offset_of!(BrinShared, queryid) == 24);
    assert!(offset_of!(BrinShared, workersdonecv) == 32);
    assert!(offset_of!(BrinShared, mutex) == 44);
    assert!(offset_of!(BrinShared, nparticipantsdone) == 48);
    assert!(offset_of!(BrinShared, reltuples) == 56);
    assert!(offset_of!(BrinShared, indtuples) == 64);
    assert!(BUFFERALIGN(size_of::<BrinShared>()) == 96);

    assert!(size_of::<BrinLeader>() == 56);
    assert!(offset_of!(BrinLeader, pcxt) == 0);
    assert!(offset_of!(BrinLeader, nparticipanttuplesorts) == 8);
    assert!(offset_of!(BrinLeader, brinshared) == 16);
    assert!(offset_of!(BrinLeader, sharedsort) == 24);
    assert!(offset_of!(BrinLeader, snapshot) == 32);
    assert!(offset_of!(BrinLeader, walusage) == 40);
    assert!(offset_of!(BrinLeader, bufferusage) == 48);

    assert!(size_of::<BrinBuildState>() == 112);
    assert!(offset_of!(BrinBuildState, bs_irel) == 0);
    assert!(offset_of!(BrinBuildState, bs_numtuples) == 8);
    assert!(offset_of!(BrinBuildState, bs_reltuples) == 16);
    assert!(offset_of!(BrinBuildState, bs_currentInsertBuf) == 24);
    assert!(offset_of!(BrinBuildState, bs_pagesPerRange) == 28);
    assert!(offset_of!(BrinBuildState, bs_currRangeStart) == 32);
    assert!(offset_of!(BrinBuildState, bs_maxRangeStart) == 36);
    assert!(offset_of!(BrinBuildState, bs_rmAccess) == 40);
    assert!(offset_of!(BrinBuildState, bs_bdesc) == 48);
    assert!(offset_of!(BrinBuildState, bs_dtuple) == 56);
    assert!(offset_of!(BrinBuildState, bs_emptyTuple) == 64);
    assert!(offset_of!(BrinBuildState, bs_emptyTupleLen) == 72);
    assert!(offset_of!(BrinBuildState, bs_context) == 80);
    assert!(offset_of!(BrinBuildState, bs_leader) == 88);
    assert!(offset_of!(BrinBuildState, bs_worker_id) == 96);
    assert!(offset_of!(BrinBuildState, bs_sortstate) == 104);

    assert!(size_of::<BrinInsertState>() == 24);
    assert!(offset_of!(BrinInsertState, bis_rmAccess) == 0);
    assert!(offset_of!(BrinInsertState, bis_desc) == 8);
    assert!(offset_of!(BrinInsertState, bis_pages_per_range) == 16);

    assert!(size_of::<BrinOpaque>() == 24);
    assert!(offset_of!(BrinOpaque, bo_pagesPerRange) == 0);
    assert!(offset_of!(BrinOpaque, bo_rmAccess) == 8);
    assert!(offset_of!(BrinOpaque, bo_bdesc) == 16);
};

const BRIN_ALL_BLOCKRANGES: BlockNumber = InvalidBlockNumber;

/*
 * BRIN handler function: return IndexAmRoutine with access method parameters
 * and callbacks.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* fcinfo is unused, as in the C */
pub unsafe extern "C" fn brinhandler(fcinfo: FunctionCallInfo) -> Datum {
    static amroutine: IndexAmRoutine = IndexAmRoutine {
        type_: T_IndexAmRoutine,
        amstrategies: 0,
        amsupport: BRIN_LAST_OPTIONAL_PROCNUM as uint16,
        amoptsprocnum: BRIN_PROCNUM_OPTIONS as uint16,
        amcanorder: false,
        amcanorderbyop: false,
        amcanhash: false,
        amconsistentequality: false,
        amconsistentordering: false,
        amcanbackward: false,
        amcanunique: false,
        amcanmulticol: true,
        amoptionalkey: true,
        amsearcharray: false,
        amsearchnulls: true,
        amstorage: true,
        amclusterable: false,
        ampredlocks: false,
        amcanparallel: false,
        amcanbuildparallel: true,
        amcaninclude: false,
        amusemaintenanceworkmem: false,
        amsummarizing: true,
        amparallelvacuumoptions: VACUUM_OPTION_PARALLEL_CLEANUP as uint8,
        amkeytype: InvalidOid,

        ambuild: Some(brinbuild),
        ambuildempty: Some(brinbuildempty),
        aminsert: Some(brininsert),
        aminsertcleanup: Some(brininsertcleanup),
        ambulkdelete: Some(brinbulkdelete),
        amvacuumcleanup: Some(brinvacuumcleanup),
        amcanreturn: None,
        amcostestimate: Some(brincostestimate),
        amgettreeheight: None,
        amoptions: Some(brinoptions),
        amproperty: None,
        ambuildphasename: None,
        amvalidate: Some(brinvalidate),
        amadjustmembers: None,
        ambeginscan: Some(brinbeginscan),
        amrescan: Some(brinrescan),
        amgettuple: None,
        amgetbitmap: Some(bringetbitmap),
        amendscan: Some(brinendscan),
        ammarkpos: None,
        amrestrpos: None,
        amestimateparallelscan: None,
        aminitparallelscan: None,
        amparallelrescan: None,
        amtranslatestrategy: None,
        amtranslatecmptype: None,
    };

    PointerGetDatum(&raw const amroutine)
}

/*
 * Initialize a BrinInsertState to maintain state to be used across multiple
 * tuple inserts, within the same command.
 */
unsafe fn initialize_brin_insertstate(
    idxRel: Relation,
    indexInfo: *mut IndexInfo,
) -> *mut BrinInsertState {
    let bistate: *mut BrinInsertState;
    let oldcxt: MemoryContext;

    oldcxt = MemoryContextSwitchTo((*indexInfo).ii_Context);
    bistate = palloc0_object::<BrinInsertState>();
    (*bistate).bis_desc = brin_build_desc(idxRel);
    (*bistate).bis_rmAccess = brinRevmapInitialize(idxRel, &raw mut (*bistate).bis_pages_per_range);
    (*indexInfo).ii_AmCache = bistate as *mut c_void;
    MemoryContextSwitchTo(oldcxt);

    bistate
}

/*
 * A tuple in the heap is being inserted.  To keep a brin index up to date,
 * we need to obtain the relevant index tuple and compare its stored values
 * with those of the new tuple.  If the tuple values are not consistent with
 * the summary tuple, we need to update the index tuple.
 *
 * If autosummarization is enabled, check if we need to summarize the previous
 * page range.
 *
 * If the range is not currently summarized (i.e. the revmap returns NULL for
 * it), there's nothing to do for this tuple.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* heapRel, checkUnique and indexUnchanged are unused, as in the C */
#[allow(unused_assignments)] /* the C initializes need_insert, then assigns it */
pub unsafe extern "C" fn brininsert(
    idxRel: Relation,
    values: *mut Datum,
    nulls: *mut bool,
    heaptid: ItemPointer,
    heapRel: Relation,
    checkUnique: IndexUniqueCheck,
    indexUnchanged: bool,
    indexInfo: *mut IndexInfo,
) -> bool {
    pg_func!(brininsert);
    let pagesPerRange: BlockNumber;
    let origHeapBlk: BlockNumber;
    let heapBlk: BlockNumber;
    let mut bistate: *mut BrinInsertState = (*indexInfo).ii_AmCache as *mut BrinInsertState;
    let revmap: *mut BrinRevmap;
    let bdesc: *mut BrinDesc;
    let mut buf: Buffer = InvalidBuffer;
    let mut tupcxt: MemoryContext = null_mut();
    let oldcxt: MemoryContext = CurrentMemoryContext;
    let autosummarize: bool = BrinGetAutoSummarize(idxRel);

    /*
     * If first time through in this statement, initialize the insert state
     * that we keep for all the inserts in the command.
     */
    if bistate.is_null() {
        bistate = initialize_brin_insertstate(idxRel, indexInfo);
    }

    revmap = (*bistate).bis_rmAccess;
    bdesc = (*bistate).bis_desc;
    pagesPerRange = (*bistate).bis_pages_per_range;

    /*
     * origHeapBlk is the block number where the insertion occurred.  heapBlk
     * is the first block in the corresponding page range.
     */
    origHeapBlk = ItemPointerGetBlockNumber(heaptid);
    heapBlk = (origHeapBlk / pagesPerRange).wrapping_mul(pagesPerRange);

    loop {
        let mut need_insert: bool = false;
        let mut off: OffsetNumber = 0; /* uninitialized in the C */
        let brtup: *mut BrinTuple;
        let dtup: *mut BrinMemTuple;

        CHECK_FOR_INTERRUPTS();

        /*
         * If auto-summarization is enabled and we just inserted the first
         * tuple into the first block of a new non-first page range, request a
         * summarization run of the previous range.
         */
        if autosummarize
            && heapBlk > 0
            && heapBlk == origHeapBlk
            && ItemPointerGetOffsetNumber(heaptid) as c_int == FirstOffsetNumber as c_int
        {
            let lastPageRange: BlockNumber = heapBlk - 1;
            let lastPageTuple: *mut BrinTuple;

            lastPageTuple = brinGetTupleForHeapBlock(
                revmap,
                lastPageRange,
                &raw mut buf,
                &raw mut off,
                null_mut(),
                BUFFER_LOCK_SHARE as c_int,
            );
            if lastPageTuple.is_null() {
                let recorded: bool;

                recorded = AutoVacuumRequestWork(
                    AVW_BRINSummarizeRange,
                    RelationGetRelid(idxRel),
                    lastPageRange,
                );
                if !recorded {
                    ereport!(
                        LOG,
                        errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                        errmsg!(
                            "request for BRIN range summarization for index \"%s\" page %u was not recorded",
                            RelationGetRelationName(idxRel),
                            lastPageRange
                        )
                    );
                }
            } else {
                LockBuffer(buf, BUFFER_LOCK_UNLOCK);
            }
        }

        brtup = brinGetTupleForHeapBlock(
            revmap,
            heapBlk,
            &raw mut buf,
            &raw mut off,
            null_mut(),
            BUFFER_LOCK_SHARE as c_int,
        );

        /* if range is unsummarized, there's nothing to do */
        if brtup.is_null() {
            break;
        }

        /* First time through in this brininsert call? */
        if tupcxt.is_null() {
            tupcxt = AllocSetContextCreate(
                CurrentMemoryContext,
                c"brininsert cxt",
                /* ALLOCSET_DEFAULT_SIZES */
                ALLOCSET_DEFAULT_MINSIZE as Size,
                ALLOCSET_DEFAULT_INITSIZE as Size,
                ALLOCSET_DEFAULT_MAXSIZE as Size,
            );
            MemoryContextSwitchTo(tupcxt);
        }

        dtup = brin_deform_tuple(bdesc, brtup, null_mut());

        need_insert = add_values_to_range(idxRel, bdesc, dtup, values, nulls);

        if !need_insert {
            /*
             * The tuple is consistent with the new values, so there's nothing
             * to do.
             */
            LockBuffer(buf, BUFFER_LOCK_UNLOCK);
        } else {
            let page: Page = BufferGetPage(buf);
            let lp: ItemId = PageGetItemId(page, off);
            let origsz: Size;
            let origtup: *mut BrinTuple;
            let mut newsz: Size = 0; /* uninitialized in the C */
            let newtup: *mut BrinTuple;
            let samepage: bool;

            /*
             * Make a copy of the old tuple, so that we can compare it after
             * re-acquiring the lock.
             */
            origsz = ItemIdGetLength(lp) as Size;
            origtup = brin_copy_tuple(brtup, origsz, null_mut(), null_mut());

            /*
             * Before releasing the lock, check if we can attempt a same-page
             * update.  Another process could insert a tuple concurrently in
             * the same page though, so downstream we must be prepared to cope
             * if this turns out to not be possible after all.
             */
            newtup = brin_form_tuple(bdesc, heapBlk, dtup, &raw mut newsz);
            samepage = brin_can_do_samepage_update(buf, origsz, newsz);
            LockBuffer(buf, BUFFER_LOCK_UNLOCK);

            /*
             * Try to update the tuple.  If this doesn't work for whatever
             * reason, we need to restart from the top; the revmap might be
             * pointing at a different tuple for this block now, so we need to
             * recompute to ensure both our new heap tuple and the other
             * inserter's are covered by the combined tuple.  It might be that
             * we don't need to update at all.
             */
            if !brin_doupdate(
                idxRel,
                pagesPerRange,
                revmap,
                heapBlk,
                buf,
                off,
                origtup,
                origsz,
                newtup,
                newsz,
                samepage,
            ) {
                /* no luck; start over */
                MemoryContextReset(tupcxt);
                continue;
            }
        }

        /* success! */
        break;
    }

    if BufferIsValid(buf) {
        ReleaseBuffer(buf);
    }
    MemoryContextSwitchTo(oldcxt);
    if !tupcxt.is_null() {
        MemoryContextDelete(tupcxt);
    }

    false
}

/*
 * Callback to clean up the BrinInsertState once all tuple inserts are done.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* index is unused, as in the C */
pub unsafe extern "C" fn brininsertcleanup(index: Relation, indexInfo: *mut IndexInfo) {
    let bistate: *mut BrinInsertState = (*indexInfo).ii_AmCache as *mut BrinInsertState;

    /* bail out if cache not initialized */
    if bistate.is_null() {
        return;
    }

    /* do this first to avoid dangling pointer if we fail partway through */
    (*indexInfo).ii_AmCache = null_mut();

    /*
     * Clean up the revmap. Note that the brinDesc has already been cleaned up
     * as part of its own memory context.
     */
    brinRevmapTerminate((*bistate).bis_rmAccess);
    pfree(bistate as *mut c_void);
}

/*
 * Initialize state for a BRIN index scan.
 *
 * We read the metapage here to determine the pages-per-range number that this
 * index was built with.  Note that since this cannot be changed while we're
 * holding lock on index, it's not necessary to recompute it during brinrescan.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brinbeginscan(
    r: Relation,
    nkeys: c_int,
    norderbys: c_int,
) -> IndexScanDesc {
    let scan: IndexScanDesc;
    let opaque: *mut BrinOpaque;

    scan = RelationGetIndexScan(r, nkeys, norderbys);

    opaque = palloc_object::<BrinOpaque>();
    (*opaque).bo_rmAccess = brinRevmapInitialize(r, &raw mut (*opaque).bo_pagesPerRange);
    (*opaque).bo_bdesc = brin_build_desc(r);
    (*scan).opaque = opaque as *mut c_void;

    scan
}

/*
 * Execute the index scan.
 *
 * This works by reading index TIDs from the revmap, and obtaining the index
 * tuples pointed to by them; the summary values in the index tuples are
 * compared to the scan keys.  We return into the TID bitmap all the pages in
 * ranges corresponding to index tuples that match the scan keys.
 *
 * If a TID from the revmap is read as InvalidTID, we know that range is
 * unsummarized.  Pages in those ranges need to be returned regardless of scan
 * keys.
 */
#[unsafe(no_mangle)]
#[allow(clippy::int_plus_one)] /* the C's "pageno <= Min(...) - 1" */
pub unsafe extern "C" fn bringetbitmap(scan: IndexScanDesc, tbm: *mut TIDBitmap) -> int64 {
    let idxRel: Relation = (*scan).indexRelation;
    let mut buf: Buffer = InvalidBuffer;
    let bdesc: *mut BrinDesc;
    let heapOid: Oid;
    let heapRel: Relation;
    let opaque: *mut BrinOpaque;
    let nblocks: BlockNumber;
    let mut totalpages: int64 = 0;
    let consistentFn: *mut FmgrInfo;
    let oldcxt: MemoryContext;
    let perRangeCxt: MemoryContext;
    let mut dtup: *mut BrinMemTuple;
    let mut btup: *mut BrinTuple = null_mut();
    let mut btupsz: Size = 0;
    let keys: *mut *mut ScanKey;
    let nullkeys: *mut *mut ScanKey;
    let nkeys: *mut c_int;
    let nnullkeys: *mut c_int;
    let mut ptr: *mut c_char;
    let len: Size;
    let tmp: *mut c_char; /* PG_USED_FOR_ASSERTS_ONLY */

    opaque = (*scan).opaque as *mut BrinOpaque;
    bdesc = (*opaque).bo_bdesc;
    pgstat_count_index_scan(idxRel);
    if !(*scan).instrument.is_null() {
        (*(*scan).instrument).nsearches = (*(*scan).instrument).nsearches.wrapping_add(1);
    }

    /*
     * We need to know the size of the table so that we know how long to
     * iterate on the revmap.
     */
    heapOid = IndexGetRelation(RelationGetRelid(idxRel), false);
    heapRel = table_open(heapOid, AccessShareLock as LOCKMODE);
    nblocks = RelationGetNumberOfBlocks(heapRel);
    table_close(heapRel, AccessShareLock as LOCKMODE);

    /*
     * Make room for the consistent support procedures of indexed columns.  We
     * don't look them up here; we do that lazily the first time we see a scan
     * key reference each of them.  We rely on zeroing fn_oid to InvalidOid.
     */
    consistentFn = palloc0_array::<FmgrInfo>((*(*bdesc).bd_tupdesc).natts as Size);

    /*
     * Make room for per-attribute lists of scan keys that we'll pass to the
     * consistent support procedure. We don't know which attributes have scan
     * keys, so we allocate space for all attributes. That may use more memory
     * but it's probably cheaper than determining which attributes are used.
     *
     * We keep null and regular keys separate, so that we can pass just the
     * regular keys to the consistent function easily.
     *
     * To reduce the allocation overhead, we allocate one big chunk and then
     * carve it into smaller arrays ourselves. All the pieces have exactly the
     * same lifetime, so that's OK.
     *
     * XXX The widest index can have 32 attributes, so the amount of wasted
     * memory is negligible. We could invent a more compact approach (with
     * just space for used attributes) but that would make the matching more
     * complex so it's not a good trade-off.
     */
    /* every product and sum is in size_t, the int operands converted to it */
    let natts: Size = (*(*bdesc).bd_tupdesc).natts as Size;
    let numberOfKeys: Size = (*scan).numberOfKeys as Size;
    len = MAXALIGN(size_of::<*mut ScanKey>().wrapping_mul(natts)) /* regular keys */
        .wrapping_add(MAXALIGN(size_of::<ScanKey>().wrapping_mul(numberOfKeys)).wrapping_mul(natts))
        .wrapping_add(MAXALIGN(size_of::<c_int>().wrapping_mul(natts)))
        .wrapping_add(MAXALIGN(size_of::<*mut ScanKey>().wrapping_mul(natts))) /* NULL keys */
        .wrapping_add(MAXALIGN(size_of::<ScanKey>().wrapping_mul(numberOfKeys)).wrapping_mul(natts))
        .wrapping_add(MAXALIGN(size_of::<c_int>().wrapping_mul(natts)));

    ptr = palloc(len) as *mut c_char;
    tmp = ptr;

    keys = ptr as *mut *mut ScanKey;
    ptr = ptr.wrapping_add(MAXALIGN(size_of::<*mut ScanKey>().wrapping_mul(natts)));

    nullkeys = ptr as *mut *mut ScanKey;
    ptr = ptr.wrapping_add(MAXALIGN(size_of::<*mut ScanKey>().wrapping_mul(natts)));

    nkeys = ptr as *mut c_int;
    ptr = ptr.wrapping_add(MAXALIGN(size_of::<c_int>().wrapping_mul(natts)));

    nnullkeys = ptr as *mut c_int;
    ptr = ptr.wrapping_add(MAXALIGN(size_of::<c_int>().wrapping_mul(natts)));

    let mut i: c_int = 0;
    while i < (*(*bdesc).bd_tupdesc).natts {
        *keys.add(i as usize) = ptr as *mut ScanKey;
        ptr = ptr.wrapping_add(MAXALIGN(size_of::<ScanKey>().wrapping_mul(numberOfKeys)));

        *nullkeys.add(i as usize) = ptr as *mut ScanKey;
        ptr = ptr.wrapping_add(MAXALIGN(size_of::<ScanKey>().wrapping_mul(numberOfKeys)));
        i += 1;
    }

    Assert!(tmp.wrapping_add(len) == ptr);

    /* zero the number of keys */
    memset(
        nkeys as *mut c_void,
        0,
        size_of::<c_int>().wrapping_mul(natts),
    );
    memset(
        nnullkeys as *mut c_void,
        0,
        size_of::<c_int>().wrapping_mul(natts),
    );

    /* Preprocess the scan keys - split them into per-attribute arrays. */
    let mut keyno: c_int = 0;
    while keyno < (*scan).numberOfKeys {
        let key: ScanKey = (*scan).keyData.add(keyno as usize);
        let keyattno: AttrNumber = (*key).sk_attno;
        let ka: usize = (keyattno as c_int - 1) as usize;

        /*
         * The collation of the scan key must match the collation used in the
         * index column (but only if the search is not IS NULL/ IS NOT NULL).
         * Otherwise we shouldn't be using this index ...
         */
        Assert!(
            ((*key).sk_flags & SK_ISNULL) != 0
                || ((*key).sk_collation
                    == (*TupleDescAttr((*bdesc).bd_tupdesc, keyattno as c_int - 1)).attcollation)
        );

        /*
         * First time we see this index attribute, so init as needed.
         *
         * This is a bit of an overkill - we don't know how many scan keys are
         * there for this attribute, so we simply allocate the largest number
         * possible (as if all keys were for this attribute). This may waste a
         * bit of memory, but we only expect small number of scan keys in
         * general, so this should be negligible, and repeated repalloc calls
         * are not free either.
         */
        if (*consistentFn.add(ka)).fn_oid == InvalidOid {
            let tmp: *mut FmgrInfo;

            /* First time we see this attribute, so no key/null keys. */
            Assert!(*nkeys.add(ka) == 0);
            Assert!(*nnullkeys.add(ka) == 0);

            tmp = index_getprocinfo(idxRel, keyattno, BRIN_PROCNUM_CONSISTENT as uint16);
            fmgr_info_copy(consistentFn.add(ka), tmp, CurrentMemoryContext);
        }

        /* Add key to the proper per-attribute array. */
        if ((*key).sk_flags & SK_ISNULL) != 0 {
            *(*nullkeys.add(ka)).add(*nnullkeys.add(ka) as usize) = key;
            *nnullkeys.add(ka) += 1;
        } else {
            *(*keys.add(ka)).add(*nkeys.add(ka) as usize) = key;
            *nkeys.add(ka) += 1;
        }
        keyno += 1;
    }

    /* allocate an initial in-memory tuple, out of the per-range memcxt */
    dtup = brin_new_memtuple(bdesc);

    /*
     * Setup and use a per-range memory context, which is reset every time we
     * loop below.  This avoids having to free the tuples within the loop.
     */
    perRangeCxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"bringetbitmap cxt",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    oldcxt = MemoryContextSwitchTo(perRangeCxt);

    /*
     * Now scan the revmap.  We start by querying for heap page 0,
     * incrementing by the number of pages per range; this gives us a full
     * view of the table.  We make use of uint64 for heapBlk as a BlockNumber
     * could wrap for tables with close to 2^32 pages.
     */
    let mut heapBlk: uint64 = 0;
    while heapBlk < nblocks as uint64 {
        let mut addrange: bool;
        let mut gottuple: bool = false;
        let tup: *mut BrinTuple;
        let mut off: OffsetNumber = 0; /* uninitialized in the C */
        let mut size: Size = 0; /* uninitialized in the C */

        CHECK_FOR_INTERRUPTS();

        MemoryContextReset(perRangeCxt);

        tup = brinGetTupleForHeapBlock(
            (*opaque).bo_rmAccess,
            heapBlk as BlockNumber,
            &raw mut buf,
            &raw mut off,
            &raw mut size,
            BUFFER_LOCK_SHARE as c_int,
        );
        if !tup.is_null() {
            gottuple = true;
            btup = brin_copy_tuple(tup, size, btup, &raw mut btupsz);
            LockBuffer(buf, BUFFER_LOCK_UNLOCK);
        }

        /*
         * For page ranges with no indexed tuple, we must return the whole
         * range; otherwise, compare it to the scan keys.
         */
        if !gottuple {
            addrange = true;
        } else {
            dtup = brin_deform_tuple(bdesc, btup, dtup);
            if (*dtup).bt_placeholder {
                /*
                 * Placeholder tuples are always returned, regardless of the
                 * values stored in them.
                 */
                addrange = true;
            } else {
                let mut attno: c_int;

                /*
                 * Compare scan keys with summary values stored for the range.
                 * If scan keys are matched, the page range must be added to
                 * the bitmap.  We initially assume the range needs to be
                 * added; in particular this serves the case where there are
                 * no keys.
                 */
                addrange = true;
                attno = 1;
                while attno <= (*(*bdesc).bd_tupdesc).natts {
                    let bval: *mut BrinValues;
                    let add: Datum;
                    let collation: Oid;
                    let a: usize = (attno - 1) as usize;

                    /*
                     * skip attributes without any scan keys (both regular and
                     * IS [NOT] NULL)
                     */
                    if *nkeys.add(a) == 0 && *nnullkeys.add(a) == 0 {
                        attno += 1;
                        continue;
                    }

                    bval = (*dtup).bt_columns.as_mut_ptr().add(a);

                    /*
                     * If the BRIN tuple indicates that this range is empty,
                     * we can skip it: there's nothing to match.  We don't
                     * need to examine the next columns.
                     */
                    if (*dtup).bt_empty_range {
                        addrange = false;
                        break;
                    }

                    /*
                     * First check if there are any IS [NOT] NULL scan keys,
                     * and if we're violating them. In that case we can
                     * terminate early, without invoking the support function.
                     *
                     * As there may be more keys, we can only determine
                     * mismatch within this loop.
                     */
                    if (**(*bdesc).bd_info.as_mut_ptr().add(a)).oi_regular_nulls
                        && !check_null_keys(bval, *nullkeys.add(a), *nnullkeys.add(a))
                    {
                        /*
                         * If any of the IS [NOT] NULL keys failed, the page
                         * range as a whole can't pass. So terminate the loop.
                         */
                        addrange = false;
                        break;
                    }

                    /*
                     * So either there are no IS [NOT] NULL keys, or all
                     * passed. If there are no regular scan keys, we're done -
                     * the page range matches. If there are regular keys, but
                     * the page range is marked as 'all nulls' it can't
                     * possibly pass (we're assuming the operators are
                     * strict).
                     */

                    /* No regular scan keys - page range as a whole passes. */
                    if *nkeys.add(a) == 0 {
                        attno += 1;
                        continue;
                    }

                    Assert!((*nkeys.add(a) > 0) && (*nkeys.add(a) <= (*scan).numberOfKeys));

                    /* If it is all nulls, it cannot possibly be consistent. */
                    if (*bval).bv_allnulls {
                        addrange = false;
                        break;
                    }

                    /*
                     * Collation from the first key (has to be the same for
                     * all keys for the same attribute).
                     */
                    collation = (**(*keys.add(a))).sk_collation;

                    /*
                     * Check whether the scan key is consistent with the page
                     * range values; if so, have the pages in the range added
                     * to the output bitmap.
                     *
                     * The opclass may or may not support processing of
                     * multiple scan keys. We can determine that based on the
                     * number of arguments - functions with extra parameter
                     * (number of scan keys) do support this, otherwise we
                     * have to simply pass the scan keys one by one.
                     */
                    if (*consistentFn.add(a)).fn_nargs >= 4 {
                        /* Check all keys at once */
                        add = FunctionCall4Coll(
                            consistentFn.add(a),
                            collation,
                            PointerGetDatum(bdesc),
                            PointerGetDatum(bval),
                            PointerGetDatum(*keys.add(a)),
                            Int32GetDatum(*nkeys.add(a)),
                        );
                        addrange = DatumGetBool(add);
                    } else {
                        /*
                         * Check keys one by one
                         *
                         * When there are multiple scan keys, failure to meet
                         * the criteria for a single one of them is enough to
                         * discard the range as a whole, so break out of the
                         * loop as soon as a false return value is obtained.
                         */
                        let mut keyno: c_int;

                        keyno = 0;
                        while keyno < *nkeys.add(a) {
                            let add: Datum = FunctionCall3Coll(
                                consistentFn.add(a),
                                (**(*keys.add(a)).add(keyno as usize)).sk_collation,
                                PointerGetDatum(bdesc),
                                PointerGetDatum(bval),
                                PointerGetDatum(*(*keys.add(a)).add(keyno as usize)),
                            );
                            addrange = DatumGetBool(add);
                            if !addrange {
                                break;
                            }
                            keyno += 1;
                        }
                    }

                    /*
                     * If we found a scan key eliminating the range, no need
                     * to check additional ones.
                     */
                    if !addrange {
                        break;
                    }
                    attno += 1;
                }
            }
        }

        /* add the pages in the range to the output bitmap, if needed */
        if addrange {
            let mut pageno: uint64;

            /* Min(BlockNumber, uint64) is computed in uint64 */
            pageno = heapBlk;
            while pageno
                <= Min(
                    nblocks as uint64,
                    heapBlk + (*opaque).bo_pagesPerRange as uint64,
                ) - 1
            {
                MemoryContextSwitchTo(oldcxt);
                tbm_add_page(tbm, pageno as BlockNumber);
                totalpages = totalpages.wrapping_add(1);
                MemoryContextSwitchTo(perRangeCxt);
                pageno += 1;
            }
        }
        heapBlk += (*opaque).bo_pagesPerRange as uint64;
    }

    MemoryContextSwitchTo(oldcxt);
    MemoryContextDelete(perRangeCxt);

    if buf != InvalidBuffer {
        ReleaseBuffer(buf);
    }

    /*
     * XXX We have an approximation of the number of *pages* that our scan
     * returns, but we don't have a precise idea of the number of heap tuples
     * involved.
     */
    totalpages.wrapping_mul(10)
}

/*
 * Re-initialize state for a BRIN index scan
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* nscankeys, orderbys and norderbys are unused, as in the C */
pub unsafe extern "C" fn brinrescan(
    scan: IndexScanDesc,
    scankey: ScanKey,
    nscankeys: c_int,
    orderbys: ScanKey,
    norderbys: c_int,
) {
    /*
     * Other index AMs preprocess the scan keys at this point, or sometime
     * early during the scan; this lets them optimize by removing redundant
     * keys, or doing early returns when they are impossible to satisfy; see
     * _bt_preprocess_keys for an example.  Something like that could be added
     * here someday, too.
     */

    if !scankey.is_null() && (*scan).numberOfKeys > 0 {
        memcpy(
            (*scan).keyData as *mut c_void,
            scankey as *const c_void,
            ((*scan).numberOfKeys as usize).wrapping_mul(size_of::<ScanKeyData>()),
        );
    }
}

/*
 * Close down a BRIN index scan
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brinendscan(scan: IndexScanDesc) {
    let opaque: *mut BrinOpaque = (*scan).opaque as *mut BrinOpaque;

    brinRevmapTerminate((*opaque).bo_rmAccess);
    brin_free_desc((*opaque).bo_bdesc);
    pfree(opaque as *mut c_void);
}

/*
 * Per-heap-tuple callback for table_index_build_scan.
 *
 * Note we don't worry about the page range at the end of the table here; it is
 * present in the build state struct after we're called the last time, but not
 * inserted into the index.  Caller must ensure to do so, if appropriate.
 */
#[allow(unused_variables)] /* tupleIsAlive is unused, as in the C */
unsafe extern "C" fn brinbuildCallback(
    index: Relation,
    tid: ItemPointer,
    values: *mut Datum,
    isnull: *mut bool,
    tupleIsAlive: bool,
    brstate: *mut c_void,
) {
    #[cfg(BRIN_DEBUG)]
    pg_func!(brinbuildCallback);
    let state: *mut BrinBuildState = brstate as *mut BrinBuildState;
    let thisblock: BlockNumber;

    thisblock = ItemPointerGetBlockNumber(tid);

    /*
     * If we're in a block that belongs to a future range, summarize what
     * we've got and start afresh.  Note the scan might have skipped many
     * pages, if they were devoid of live tuples; make sure to insert index
     * tuples for those too.
     */
    while thisblock
        > (*state)
            .bs_currRangeStart
            .wrapping_add((*state).bs_pagesPerRange)
            .wrapping_sub(1)
    {
        #[cfg(BRIN_DEBUG)]
        elog!(
            DEBUG2,
            "brinbuildCallback: completed a range: %u--%u",
            (*state).bs_currRangeStart,
            (*state)
                .bs_currRangeStart
                .wrapping_add((*state).bs_pagesPerRange)
        );

        /* create the index tuple and insert it */
        form_and_insert_tuple(state);

        /* set state to correspond to the next range */
        (*state).bs_currRangeStart = (*state)
            .bs_currRangeStart
            .wrapping_add((*state).bs_pagesPerRange);

        /* re-initialize state for it */
        brin_memtuple_initialize((*state).bs_dtuple, (*state).bs_bdesc);
    }

    /* Accumulate the current tuple into the running state */
    let _ = add_values_to_range(index, (*state).bs_bdesc, (*state).bs_dtuple, values, isnull);
}

/*
 * Per-heap-tuple callback for table_index_build_scan with parallelism.
 *
 * A version of the callback used by parallel index builds. The main difference
 * is that instead of writing the BRIN tuples into the index, we write them
 * into a shared tuplesort, and leave the insertion up to the leader (which may
 * reorder them a bit etc.). The callback also does not generate empty ranges,
 * those will be added by the leader when merging results from workers.
 */
#[allow(unused_variables)] /* tupleIsAlive is unused, as in the C */
unsafe extern "C" fn brinbuildCallbackParallel(
    index: Relation,
    tid: ItemPointer,
    values: *mut Datum,
    isnull: *mut bool,
    tupleIsAlive: bool,
    brstate: *mut c_void,
) {
    #[cfg(BRIN_DEBUG)]
    pg_func!(brinbuildCallbackParallel);
    let state: *mut BrinBuildState = brstate as *mut BrinBuildState;
    let thisblock: BlockNumber;

    thisblock = ItemPointerGetBlockNumber(tid);

    /*
     * If we're in a block that belongs to a different range, summarize what
     * we've got and start afresh.  Note the scan might have skipped many
     * pages, if they were devoid of live tuples; we do not create empty BRIN
     * ranges here - the leader is responsible for filling them in.
     *
     * Unlike serial builds, parallel index builds allow synchronized seqscans
     * (because that's what parallel scans do). This means the block may wrap
     * around to the beginning of the relation, so the condition needs to
     * check for both future and past ranges.
     */
    if (thisblock < (*state).bs_currRangeStart)
        || (thisblock
            > (*state)
                .bs_currRangeStart
                .wrapping_add((*state).bs_pagesPerRange)
                .wrapping_sub(1))
    {
        #[cfg(BRIN_DEBUG)]
        elog!(
            DEBUG2,
            "brinbuildCallbackParallel: completed a range: %u--%u",
            (*state).bs_currRangeStart,
            (*state)
                .bs_currRangeStart
                .wrapping_add((*state).bs_pagesPerRange)
        );

        /* create the index tuple and write it into the tuplesort */
        form_and_spill_tuple(state);

        /*
         * Set state to correspond to the next range (for this block).
         *
         * This skips ranges that are either empty (and so we don't get any
         * tuples to summarize), or processed by other workers. We can't
         * differentiate those cases here easily, so we leave it up to the
         * leader to fill empty ranges where needed.
         */
        (*state).bs_currRangeStart = (*state)
            .bs_pagesPerRange
            .wrapping_mul(thisblock / (*state).bs_pagesPerRange);

        /* re-initialize state for it */
        brin_memtuple_initialize((*state).bs_dtuple, (*state).bs_bdesc);
    }

    /* Accumulate the current tuple into the running state */
    let _ = add_values_to_range(index, (*state).bs_bdesc, (*state).bs_dtuple, values, isnull);
}

/*
 * brinbuild() -- build a new BRIN index.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brinbuild(
    heap: Relation,
    index: Relation,
    indexInfo: *mut IndexInfo,
) -> *mut IndexBuildResult {
    pg_func!(brinbuild);
    let result: *mut IndexBuildResult;
    let reltuples: f64;
    let idxtuples: f64;
    let revmap: *mut BrinRevmap;
    let state: *mut BrinBuildState;
    let meta: Buffer;
    let mut pagesPerRange: BlockNumber = 0; /* uninitialized in the C */

    /*
     * We expect to be called exactly once for any index relation.
     */
    if RelationGetNumberOfBlocks(index) != 0 {
        elog!(
            ERROR,
            "index \"%s\" already contains data",
            RelationGetRelationName(index)
        );
    }

    /*
     * Critical section not required, because on error the creation of the
     * whole relation will be rolled back.
     */

    meta = ExtendBufferedRel(
        BMR_REL(index),
        MAIN_FORKNUM,
        null_mut(),
        (EB_LOCK_FIRST | EB_SKIP_EXTENSION_LOCK) as uint32,
    );
    Assert!(BufferGetBlockNumber(meta) == BRIN_METAPAGE_BLKNO as BlockNumber);

    brin_metapage_init(
        BufferGetPage(meta),
        BrinGetPagesPerRange(index),
        BRIN_CURRENT_VERSION as uint16,
    );
    MarkBufferDirty(meta);

    if RelationNeedsWAL(index) {
        let mut xlrec: xl_brin_createidx = core::mem::zeroed(); /* uninitialized in the C */
        let recptr: XLogRecPtr;
        let page: Page;

        xlrec.version = BRIN_CURRENT_VERSION as uint16;
        xlrec.pagesPerRange = BrinGetPagesPerRange(index);

        XLogBeginInsert();
        XLogRegisterData(
            (&raw const xlrec).cast::<c_void>(),
            SizeOfBrinCreateIdx as uint32,
        );
        XLogRegisterBuffer(0, meta, (REGBUF_WILL_INIT | REGBUF_STANDARD) as uint8);

        recptr = XLogInsert(RM_BRIN_ID as RmgrId, XLOG_BRIN_CREATE_INDEX as uint8);

        page = BufferGetPage(meta);
        PageSetLSN(page, recptr);
    }

    UnlockReleaseBuffer(meta);

    /*
     * Initialize our state, including the deformed tuple state.
     */
    revmap = brinRevmapInitialize(index, &raw mut pagesPerRange);
    state = initialize_brin_buildstate(
        index,
        revmap,
        pagesPerRange,
        RelationGetNumberOfBlocks(heap),
    );

    /*
     * Attempt to launch parallel worker scan when required
     *
     * XXX plan_create_index_workers makes the number of workers dependent on
     * maintenance_work_mem, requiring 32MB for each worker. That makes sense
     * for btree, but not for BRIN, which can do with much less memory. So
     * maybe make that somehow less strict, optionally?
     */
    if (*indexInfo).ii_ParallelWorkers > 0 {
        _brin_begin_parallel(
            state,
            heap,
            index,
            (*indexInfo).ii_Concurrent,
            (*indexInfo).ii_ParallelWorkers,
        );
    }

    /*
     * If parallel build requested and at least one worker process was
     * successfully launched, set up coordination state, wait for workers to
     * complete. Then read all tuples from the shared tuplesort and insert
     * them into the index.
     *
     * In serial mode, simply scan the table and build the index one index
     * tuple at a time.
     */
    if !(*state).bs_leader.is_null() {
        let coordinate: SortCoordinate;

        coordinate = palloc0_object::<SortCoordinateData>();
        (*coordinate).isWorker = false;
        (*coordinate).nParticipants = (*(*state).bs_leader).nparticipanttuplesorts;
        (*coordinate).sharedsort = (*(*state).bs_leader).sharedsort;

        /*
         * Begin leader tuplesort.
         *
         * In cases where parallelism is involved, the leader receives the
         * same share of maintenance_work_mem as a serial sort (it is
         * generally treated in the same way as a serial sort once we return).
         * Parallel worker Tuplesortstates will have received only a fraction
         * of maintenance_work_mem, though.
         *
         * We rely on the lifetime of the Leader Tuplesortstate almost not
         * overlapping with any worker Tuplesortstate's lifetime.  There may
         * be some small overlap, but that's okay because we rely on leader
         * Tuplesortstate only allocating a small, fixed amount of memory
         * here. When its tuplesort_performsort() is called (by our caller),
         * and significant amounts of memory are likely to be used, all
         * workers must have already freed almost all memory held by their
         * Tuplesortstates (they are about to go away completely, too).  The
         * overall effect is that maintenance_work_mem always represents an
         * absolute high watermark on the amount of memory used by a CREATE
         * INDEX operation, regardless of the use of parallelism or any other
         * factor.
         */
        (*state).bs_sortstate =
            tuplesort_begin_index_brin(maintenance_work_mem, coordinate, TUPLESORT_NONE);

        /* scan the relation and merge per-worker results */
        reltuples = _brin_parallel_merge(state);

        _brin_end_parallel((*state).bs_leader, state);
    } else {
        /* no parallel index build */

        /*
         * Now scan the relation.  No syncscan allowed here because we want
         * the heap blocks in physical order (we want to produce the ranges
         * starting from block 0, and the callback also relies on this to not
         * generate summary for the same range twice).
         */
        reltuples = table_index_build_scan(
            heap,
            index,
            indexInfo,
            false,
            true,
            Some(brinbuildCallback),
            state as *mut c_void,
            null_mut(),
        );

        /*
         * process the final batch
         *
         * XXX Note this does not update state->bs_currRangeStart, i.e. it
         * stays set to the last range added to the index. This is OK, because
         * that's what brin_fill_empty_ranges expects.
         */
        form_and_insert_tuple(state);

        /*
         * Backfill the final ranges with empty data.
         *
         * This saves us from doing what amounts to full table scans when the
         * index with a predicate like WHERE (nonnull_column IS NULL), or
         * other very selective predicates.
         */
        brin_fill_empty_ranges(state, (*state).bs_currRangeStart, (*state).bs_maxRangeStart);
    }

    /* release resources */
    idxtuples = (*state).bs_numtuples;
    brinRevmapTerminate((*state).bs_rmAccess);
    terminate_brin_buildstate(state);

    /*
     * Return statistics
     */
    result = palloc_object::<IndexBuildResult>();

    (*result).heap_tuples = reltuples;
    (*result).index_tuples = idxtuples;

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn brinbuildempty(index: Relation) {
    let metabuf: Buffer;

    /* An empty BRIN index has a metapage only. */
    metabuf = ExtendBufferedRel(
        BMR_REL(index),
        INIT_FORKNUM,
        null_mut(),
        (EB_LOCK_FIRST | EB_SKIP_EXTENSION_LOCK) as uint32,
    );

    /* Initialize and xlog metabuffer. */
    START_CRIT_SECTION();
    brin_metapage_init(
        BufferGetPage(metabuf),
        BrinGetPagesPerRange(index),
        BRIN_CURRENT_VERSION as uint16,
    );
    MarkBufferDirty(metabuf);
    log_newpage_buffer(metabuf, true);
    END_CRIT_SECTION();

    UnlockReleaseBuffer(metabuf);
}

/*
 * brinbulkdelete
 *		Since there are no per-heap-tuple index tuples in BRIN indexes,
 *		there's not a lot we can do here.
 *
 * XXX we could mark item tuples as "dirty" (when a minimum or maximum heap
 * tuple is deleted), meaning the need to re-run summarization on the affected
 * range.  Would need to add an extra flag in brintuples for that.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* info, callback and callback_state are unused, as in the C */
pub unsafe extern "C" fn brinbulkdelete(
    info: *mut IndexVacuumInfo,
    mut stats: *mut IndexBulkDeleteResult,
    callback: IndexBulkDeleteCallback,
    callback_state: *mut c_void,
) -> *mut IndexBulkDeleteResult {
    /* allocate stats if first time through, else re-use existing struct */
    if stats.is_null() {
        stats = palloc0_object::<IndexBulkDeleteResult>();
    }

    stats
}

/*
 * This routine is in charge of "vacuuming" a BRIN index: we just summarize
 * ranges that are currently unsummarized.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brinvacuumcleanup(
    info: *mut IndexVacuumInfo,
    mut stats: *mut IndexBulkDeleteResult,
) -> *mut IndexBulkDeleteResult {
    let heapRel: Relation;

    /* No-op in ANALYZE ONLY mode */
    if (*info).analyze_only {
        return stats;
    }

    if stats.is_null() {
        stats = palloc0_object::<IndexBulkDeleteResult>();
    }
    (*stats).num_pages = RelationGetNumberOfBlocks((*info).index);
    /* rest of stats is initialized by zeroing */

    heapRel = table_open(
        IndexGetRelation(RelationGetRelid((*info).index), false),
        AccessShareLock as LOCKMODE,
    );

    brin_vacuum_scan((*info).index, (*info).strategy);

    brinsummarize(
        (*info).index,
        heapRel,
        BRIN_ALL_BLOCKRANGES,
        false,
        &raw mut (*stats).num_index_tuples,
        &raw mut (*stats).num_index_tuples,
    );

    table_close(heapRel, AccessShareLock as LOCKMODE);

    stats
}

/* relopt_parse_elt holds a C string pointer: a static of it needs Sync */
#[repr(transparent)]
struct BrinOptionsTab([relopt_parse_elt; 2]);
unsafe impl Sync for BrinOptionsTab {}

/*
 * reloptions processor for BRIN indexes
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brinoptions(reloptions: Datum, validate: bool) -> *mut bytea {
    static tab: BrinOptionsTab = BrinOptionsTab([
        relopt_parse_elt {
            optname: c"pages_per_range".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: offset_of!(BrinOptions, pagesPerRange) as c_int,
        },
        relopt_parse_elt {
            optname: c"autosummarize".as_ptr(),
            opttype: RELOPT_TYPE_BOOL,
            offset: offset_of!(BrinOptions, autosummarize) as c_int,
        },
    ]);

    build_reloptions(
        reloptions,
        validate,
        RELOPT_KIND_BRIN,
        size_of::<BrinOptions>(),
        tab.0.as_ptr(),
        /* lengthof(tab) */
        tab.0.len() as c_int,
    ) as *mut bytea
}

/*
 * SQL-callable function to scan through an index and summarize all ranges
 * that are not currently summarized.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_summarize_new_values(fcinfo: FunctionCallInfo) -> Datum {
    let relation: Datum = PG_GETARG_DATUM(fcinfo, 0);

    DirectFunctionCall2(
        brin_summarize_range,
        relation,
        Int64GetDatum(BRIN_ALL_BLOCKRANGES as int64),
    )
}

/*
 * SQL-callable function to summarize the indicated page range, if not already
 * summarized.  If the second argument is BRIN_ALL_BLOCKRANGES, all
 * unsummarized ranges are summarized.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_summarize_range(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(brin_summarize_range);
    let indexoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let heapBlk64: int64 = PG_GETARG_INT64(fcinfo, 1);
    let heapBlk: BlockNumber;
    let heapoid: Oid;
    let indexRel: Relation;
    let heapRel: Relation;
    let mut save_userid: Oid = InvalidOid; /* uninitialized in the C */
    let mut save_sec_context: c_int = 0; /* uninitialized in the C */
    let save_nestlevel: c_int;
    let mut numSummarized: f64 = 0.0;

    if RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is in progress"),
            errhint!("BRIN control functions cannot be executed during recovery.")
        );
    }

    if heapBlk64 > BRIN_ALL_BLOCKRANGES as int64 || heapBlk64 < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("block number out of range: %lld", heapBlk64)
        );
    }
    heapBlk = heapBlk64 as BlockNumber;

    /*
     * We must lock table before index to avoid deadlocks.  However, if the
     * passed indexoid isn't an index then IndexGetRelation() will fail.
     * Rather than emitting a not-very-helpful error message, postpone
     * complaining, expecting that the is-it-an-index test below will fail.
     */
    heapoid = IndexGetRelation(indexoid, true);
    if OidIsValid(heapoid) {
        heapRel = table_open(heapoid, ShareUpdateExclusiveLock as LOCKMODE);

        /*
         * Autovacuum calls us.  For its benefit, switch to the table owner's
         * userid, so that any index functions are run as that user.  Also
         * lock down security-restricted operations and arrange to make GUC
         * variable changes local to this command.  This is harmless, albeit
         * unnecessary, when called from SQL, because we fail shortly if the
         * user does not own the index.
         */
        GetUserIdAndSecContext(&raw mut save_userid, &raw mut save_sec_context);
        SetUserIdAndSecContext(
            (*(*heapRel).rd_rel).relowner,
            save_sec_context | SECURITY_RESTRICTED_OPERATION,
        );
        save_nestlevel = NewGUCNestLevel();
        RestrictSearchPath();
    } else {
        heapRel = null_mut();
        /* Set these just to suppress "uninitialized variable" warnings */
        save_userid = InvalidOid;
        save_sec_context = -1;
        save_nestlevel = -1;
    }

    indexRel = index_open(indexoid, ShareUpdateExclusiveLock as LOCKMODE);

    /* Must be a BRIN index */
    if (*(*indexRel).rd_rel).relkind != RELKIND_INDEX as c_char
        || (*(*indexRel).rd_rel).relam != BRIN_AM_OID as Oid
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "\"%s\" is not a BRIN index",
                RelationGetRelationName(indexRel)
            )
        );
    }

    /* User must own the index (comparable to privileges needed for VACUUM) */
    if !heapRel.is_null() && !object_ownercheck(RelationRelationId as Oid, indexoid, save_userid) {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            OBJECT_INDEX,
            RelationGetRelationName(indexRel),
        );
    }

    /*
     * Since we did the IndexGetRelation call above without any lock, it's
     * barely possible that a race against an index drop/recreation could have
     * netted us the wrong table.  Recheck.
     */
    if heapRel.is_null() || heapoid != IndexGetRelation(indexoid, false) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_TABLE),
            errmsg!(
                "could not open parent table of index \"%s\"",
                RelationGetRelationName(indexRel)
            )
        );
    }

    /* see gin_clean_pending_list() */
    if (*(*indexRel).rd_index).indisvalid {
        brinsummarize(
            indexRel,
            heapRel,
            heapBlk,
            true,
            &raw mut numSummarized,
            null_mut(),
        );
    } else {
        ereport!(
            DEBUG1,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "index \"%s\" is not valid",
                RelationGetRelationName(indexRel)
            )
        );
    }

    /* Roll back any GUC changes executed by index functions */
    AtEOXact_GUC(false, save_nestlevel);

    /* Restore userid and security context */
    SetUserIdAndSecContext(save_userid, save_sec_context);

    index_close(indexRel, ShareUpdateExclusiveLock as LOCKMODE);
    table_close(heapRel, ShareUpdateExclusiveLock as LOCKMODE);

    /*
     * (int32) of a count of page ranges.  With pages_per_range = 1 and a
     * heap of more than 2^31 blocks the count exceeds INT32_MAX; the
     * conversion is then undefined in C, and compiled C gives INT_MIN on
     * x86-64 and saturates on arm64.  double_to_int_as_c gives each CPU's
     * result (RULES section 5).
     */
    Int32GetDatum(double_to_int_as_c(numSummarized))
}

/*
 * SQL-callable interface to mark a range as no longer summarized
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_desummarize_range(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(brin_desummarize_range);
    let indexoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let heapBlk64: int64 = PG_GETARG_INT64(fcinfo, 1);
    let heapBlk: BlockNumber;
    let heapoid: Oid;
    let heapRel: Relation;
    let indexRel: Relation;
    let mut done: bool;

    if RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is in progress"),
            errhint!("BRIN control functions cannot be executed during recovery.")
        );
    }

    if heapBlk64 > MaxBlockNumber as int64 || heapBlk64 < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("block number out of range: %lld", heapBlk64)
        );
    }
    heapBlk = heapBlk64 as BlockNumber;

    /*
     * We must lock table before index to avoid deadlocks.  However, if the
     * passed indexoid isn't an index then IndexGetRelation() will fail.
     * Rather than emitting a not-very-helpful error message, postpone
     * complaining, expecting that the is-it-an-index test below will fail.
     *
     * Unlike brin_summarize_range(), autovacuum never calls this.  Hence, we
     * don't switch userid.
     */
    heapoid = IndexGetRelation(indexoid, true);
    if OidIsValid(heapoid) {
        heapRel = table_open(heapoid, ShareUpdateExclusiveLock as LOCKMODE);
    } else {
        heapRel = null_mut();
    }

    indexRel = index_open(indexoid, ShareUpdateExclusiveLock as LOCKMODE);

    /* Must be a BRIN index */
    if (*(*indexRel).rd_rel).relkind != RELKIND_INDEX as c_char
        || (*(*indexRel).rd_rel).relam != BRIN_AM_OID as Oid
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "\"%s\" is not a BRIN index",
                RelationGetRelationName(indexRel)
            )
        );
    }

    /* User must own the index (comparable to privileges needed for VACUUM) */
    if !object_ownercheck(RelationRelationId as Oid, indexoid, GetUserId()) {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            OBJECT_INDEX,
            RelationGetRelationName(indexRel),
        );
    }

    /*
     * Since we did the IndexGetRelation call above without any lock, it's
     * barely possible that a race against an index drop/recreation could have
     * netted us the wrong table.  Recheck.
     */
    if heapRel.is_null() || heapoid != IndexGetRelation(indexoid, false) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_TABLE),
            errmsg!(
                "could not open parent table of index \"%s\"",
                RelationGetRelationName(indexRel)
            )
        );
    }

    /* see gin_clean_pending_list() */
    if (*(*indexRel).rd_index).indisvalid {
        /* the revmap does the hard work */
        loop {
            done = brinRevmapDesummarizeRange(indexRel, heapBlk);
            if done {
                break;
            }
        }
    } else {
        ereport!(
            DEBUG1,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "index \"%s\" is not valid",
                RelationGetRelationName(indexRel)
            )
        );
    }

    index_close(indexRel, ShareUpdateExclusiveLock as LOCKMODE);
    table_close(heapRel, ShareUpdateExclusiveLock as LOCKMODE);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Build a BrinDesc used to create or scan a BRIN index
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_build_desc(rel: Relation) -> *mut BrinDesc {
    let opcinfo: *mut *mut BrinOpcInfo;
    let bdesc: *mut BrinDesc;
    let tupdesc: TupleDesc;
    let mut totalstored: c_int = 0;
    let mut keyno: c_int;
    let totalsize: c_long;
    let cxt: MemoryContext;
    let oldcxt: MemoryContext;

    cxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"brin desc cxt",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );
    oldcxt = MemoryContextSwitchTo(cxt);
    tupdesc = RelationGetDescr(rel);

    /*
     * Obtain BrinOpcInfo for each indexed column.  While at it, accumulate
     * the number of columns stored, since the number is opclass-defined.
     */
    opcinfo = palloc_array::<*mut BrinOpcInfo>((*tupdesc).natts as Size);
    keyno = 0;
    while keyno < (*tupdesc).natts {
        let opcInfoFn: *mut FmgrInfo;
        let attr: Form_pg_attribute = TupleDescAttr(tupdesc, keyno);

        opcInfoFn = index_getprocinfo(
            rel,
            (keyno + 1) as AttrNumber,
            BRIN_PROCNUM_OPCINFO as uint16,
        );

        *opcinfo.add(keyno as usize) =
            DatumGetPointer(FunctionCall1(opcInfoFn, ObjectIdGetDatum((*attr).atttypid)))
                as *mut BrinOpcInfo;
        totalstored += (**opcinfo.add(keyno as usize)).oi_nstored as c_int;
        keyno += 1;
    }

    /* Allocate our result struct and fill it in */
    /* computed in size_t, stored in a long */
    totalsize = offset_of!(BrinDesc, bd_info)
        .wrapping_add(size_of::<*mut BrinOpcInfo>().wrapping_mul((*tupdesc).natts as usize))
        as c_long;

    bdesc = palloc(totalsize as Size) as *mut BrinDesc;
    (*bdesc).bd_context = cxt;
    (*bdesc).bd_index = rel;
    (*bdesc).bd_tupdesc = tupdesc;
    (*bdesc).bd_disktdesc = null_mut(); /* generated lazily */
    (*bdesc).bd_totalstored = totalstored;

    keyno = 0;
    while keyno < (*tupdesc).natts {
        *(*bdesc).bd_info.as_mut_ptr().add(keyno as usize) = *opcinfo.add(keyno as usize);
        keyno += 1;
    }
    pfree(opcinfo as *mut c_void);

    MemoryContextSwitchTo(oldcxt);

    bdesc
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_free_desc(bdesc: *mut BrinDesc) {
    /* make sure the tupdesc is still valid */
    Assert!((*(*bdesc).bd_tupdesc).tdrefcount >= 1);
    /* no need for retail pfree */
    MemoryContextDelete((*bdesc).bd_context);
}

/*
 * Fetch index's statistical data into *stats
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brinGetStats(index: Relation, stats: *mut BrinStatsData) {
    let metabuffer: Buffer;
    let metapage: Page;
    let metadata: *mut BrinMetaPageData;

    metabuffer = ReadBuffer(index, BRIN_METAPAGE_BLKNO as BlockNumber);
    LockBuffer(metabuffer, BUFFER_LOCK_SHARE);
    metapage = BufferGetPage(metabuffer);
    metadata = PageGetContents(metapage) as *mut BrinMetaPageData;

    (*stats).pagesPerRange = (*metadata).pagesPerRange;
    (*stats).revmapNumPages = (*metadata).lastRevmapPage.wrapping_sub(1);

    UnlockReleaseBuffer(metabuffer);
}

/*
 * Initialize a BrinBuildState appropriate to create tuples on the given index.
 */
unsafe fn initialize_brin_buildstate(
    idxRel: Relation,
    revmap: *mut BrinRevmap,
    pagesPerRange: BlockNumber,
    tablePages: BlockNumber,
) -> *mut BrinBuildState {
    let state: *mut BrinBuildState;
    let mut lastRange: BlockNumber = 0;

    state = palloc_object::<BrinBuildState>();

    (*state).bs_irel = idxRel;
    (*state).bs_numtuples = 0.0;
    (*state).bs_reltuples = 0.0;
    (*state).bs_currentInsertBuf = InvalidBuffer;
    (*state).bs_pagesPerRange = pagesPerRange;
    (*state).bs_currRangeStart = 0;
    (*state).bs_rmAccess = revmap;
    (*state).bs_bdesc = brin_build_desc(idxRel);
    (*state).bs_dtuple = brin_new_memtuple((*state).bs_bdesc);
    (*state).bs_leader = null_mut();
    (*state).bs_worker_id = 0;
    (*state).bs_sortstate = null_mut();

    /* Remember the memory context to use for an empty tuple, if needed. */
    (*state).bs_context = CurrentMemoryContext;
    (*state).bs_emptyTuple = null_mut();
    (*state).bs_emptyTupleLen = 0;

    /*
     * Calculate the start of the last page range. Page numbers are 0-based,
     * so to calculate the index we need to subtract one. The integer division
     * gives us the index of the page range.
     */
    if tablePages > 0 {
        lastRange = ((tablePages - 1) / pagesPerRange).wrapping_mul(pagesPerRange);
    }

    /* Now calculate the start of the next range. */
    (*state).bs_maxRangeStart = lastRange.wrapping_add((*state).bs_pagesPerRange);

    state
}

/*
 * Release resources associated with a BrinBuildState.
 */
unsafe fn terminate_brin_buildstate(state: *mut BrinBuildState) {
    /*
     * Release the last index buffer used.  We might as well ensure that
     * whatever free space remains in that page is available in FSM, too.
     */
    if !BufferIsInvalid((*state).bs_currentInsertBuf) {
        let page: Page;
        let freespace: Size;
        let blk: BlockNumber;

        page = BufferGetPage((*state).bs_currentInsertBuf);
        freespace = PageGetFreeSpace(page);
        blk = BufferGetBlockNumber((*state).bs_currentInsertBuf);
        ReleaseBuffer((*state).bs_currentInsertBuf);
        RecordPageWithFreeSpace((*state).bs_irel, blk, freespace);
        FreeSpaceMapVacuumRange((*state).bs_irel, blk, blk.wrapping_add(1));
    }

    brin_free_desc((*state).bs_bdesc);
    pfree((*state).bs_dtuple as *mut c_void);
    pfree(state as *mut c_void);
}

/*
 * On the given BRIN index, summarize the heap page range that corresponds
 * to the heap block number given.
 *
 * This routine can run in parallel with insertions into the heap.  To avoid
 * missing those values from the summary tuple, we first insert a placeholder
 * index tuple into the index, then execute the heap scan; transactions
 * concurrent with the scan update the placeholder tuple.  After the scan, we
 * union the placeholder tuple with the one computed by this routine.  The
 * update of the index value happens in a loop, so that if somebody updates
 * the placeholder tuple after we read it, we detect the case and try again.
 * This ensures that the concurrently inserted tuples are not lost.
 *
 * A further corner case is this routine being asked to summarize the partial
 * range at the end of the table.  heapNumBlocks is the (possibly outdated)
 * table size; if we notice that the requested range lies beyond that size,
 * we re-compute the table size after inserting the placeholder tuple, to
 * avoid missing pages that were appended recently.
 */
#[allow(clippy::manual_is_multiple_of)] /* the C's "%" in an Assert */
unsafe fn summarize_range(
    indexInfo: *mut IndexInfo,
    state: *mut BrinBuildState,
    heapRel: Relation,
    heapBlk: BlockNumber,
    heapNumBlks: BlockNumber,
) {
    pg_func!(summarize_range);
    let mut phbuf: Buffer;
    let mut phtup: *mut BrinTuple;
    let mut phsz: Size = 0; /* uninitialized in the C */
    let mut offset: OffsetNumber;
    let scanNumBlks: BlockNumber;

    /*
     * Insert the placeholder tuple
     */
    phbuf = InvalidBuffer;
    phtup = brin_form_placeholder_tuple((*state).bs_bdesc, heapBlk, &raw mut phsz);
    offset = brin_doinsert(
        (*state).bs_irel,
        (*state).bs_pagesPerRange,
        (*state).bs_rmAccess,
        &raw mut phbuf,
        heapBlk,
        phtup,
        phsz,
    );

    /*
     * Compute range end.  We hold ShareUpdateExclusive lock on table, so it
     * cannot shrink concurrently (but it can grow).
     */
    Assert!(heapBlk % (*state).bs_pagesPerRange == 0);
    if heapBlk.wrapping_add((*state).bs_pagesPerRange) > heapNumBlks {
        /*
         * If we're asked to scan what we believe to be the final range on the
         * table (i.e. a range that might be partial) we need to recompute our
         * idea of what the latest page is after inserting the placeholder
         * tuple.  Anyone that grows the table later will update the
         * placeholder tuple, so it doesn't matter that we won't scan these
         * pages ourselves.  Careful: the table might have been extended
         * beyond the current range, so clamp our result.
         *
         * Fortunately, this should occur infrequently.
         */
        scanNumBlks = Min(
            RelationGetNumberOfBlocks(heapRel).wrapping_sub(heapBlk),
            (*state).bs_pagesPerRange,
        );
    } else {
        /* Easy case: range is known to be complete */
        scanNumBlks = (*state).bs_pagesPerRange;
    }

    /*
     * Execute the partial heap scan covering the heap blocks in the specified
     * page range, summarizing the heap tuples in it.  This scan stops just
     * short of brinbuildCallback creating the new index entry.
     *
     * Note that it is critical we use the "any visible" mode of
     * table_index_build_range_scan here: otherwise, we would miss tuples
     * inserted by transactions that are still in progress, among other corner
     * cases.
     */
    (*state).bs_currRangeStart = heapBlk;
    table_index_build_range_scan(
        heapRel,
        (*state).bs_irel,
        indexInfo,
        false,
        true,
        false,
        heapBlk,
        scanNumBlks,
        Some(brinbuildCallback),
        state as *mut c_void,
        null_mut(),
    );

    /*
     * Now we update the values obtained by the scan with the placeholder
     * tuple.  We do this in a loop which only terminates if we're able to
     * update the placeholder tuple successfully; if we are not, this means
     * somebody else modified the placeholder tuple after we read it.
     */
    loop {
        let newtup: *mut BrinTuple;
        let mut newsize: Size = 0; /* uninitialized in the C */
        let didupdate: bool;
        let samepage: bool;

        CHECK_FOR_INTERRUPTS();

        /*
         * Update the summary tuple and try to update.
         */
        newtup = brin_form_tuple(
            (*state).bs_bdesc,
            heapBlk,
            (*state).bs_dtuple,
            &raw mut newsize,
        );
        samepage = brin_can_do_samepage_update(phbuf, phsz, newsize);
        didupdate = brin_doupdate(
            (*state).bs_irel,
            (*state).bs_pagesPerRange,
            (*state).bs_rmAccess,
            heapBlk,
            phbuf,
            offset,
            phtup,
            phsz,
            newtup,
            newsize,
            samepage,
        );
        brin_free_tuple(phtup);
        brin_free_tuple(newtup);

        /* If the update succeeded, we're done. */
        if didupdate {
            break;
        }

        /*
         * If the update didn't work, it might be because somebody updated the
         * placeholder tuple concurrently.  Extract the new version, union it
         * with the values we have from the scan, and start over.  (There are
         * other reasons for the update to fail, but it's simple to treat them
         * the same.)
         */
        phtup = brinGetTupleForHeapBlock(
            (*state).bs_rmAccess,
            heapBlk,
            &raw mut phbuf,
            &raw mut offset,
            &raw mut phsz,
            BUFFER_LOCK_SHARE as c_int,
        );
        /* the placeholder tuple must exist */
        if phtup.is_null() {
            elog!(ERROR, "missing placeholder tuple");
        }
        phtup = brin_copy_tuple(phtup, phsz, null_mut(), null_mut());
        LockBuffer(phbuf, BUFFER_LOCK_UNLOCK);

        /* merge it into the tuple from the heap scan */
        union_tuples((*state).bs_bdesc, (*state).bs_dtuple, phtup);
    }

    ReleaseBuffer(phbuf);
}

/*
 * Summarize page ranges that are not already summarized.  If pageRange is
 * BRIN_ALL_BLOCKRANGES then the whole table is scanned; otherwise, only the
 * page range containing the given heap page number is scanned.
 * If include_partial is true, then the partial range at the end of the table
 * is summarized, otherwise not.
 *
 * For each new index tuple inserted, *numSummarized (if not NULL) is
 * incremented; for each existing tuple, *numExisting (if not NULL) is
 * incremented.
 */
unsafe fn brinsummarize(
    index: Relation,
    heapRel: Relation,
    pageRange: BlockNumber,
    include_partial: bool,
    numSummarized: *mut f64,
    numExisting: *mut f64,
) {
    let revmap: *mut BrinRevmap;
    let mut state: *mut BrinBuildState = null_mut();
    let mut indexInfo: *mut IndexInfo = null_mut();
    let mut heapNumBlocks: BlockNumber;
    let mut pagesPerRange: BlockNumber = 0; /* uninitialized in the C */
    let mut buf: Buffer;
    let mut startBlk: BlockNumber;

    revmap = brinRevmapInitialize(index, &raw mut pagesPerRange);

    /* determine range of pages to process */
    heapNumBlocks = RelationGetNumberOfBlocks(heapRel);
    if pageRange == BRIN_ALL_BLOCKRANGES {
        startBlk = 0;
    } else {
        startBlk = (pageRange / pagesPerRange).wrapping_mul(pagesPerRange);
        heapNumBlocks = Min(heapNumBlocks, startBlk.wrapping_add(pagesPerRange));
    }
    if startBlk > heapNumBlocks {
        /* Nothing to do if start point is beyond end of table */
        brinRevmapTerminate(revmap);
        return;
    }

    /*
     * Scan the revmap to find unsummarized items.
     */
    buf = InvalidBuffer;
    while startBlk < heapNumBlocks {
        let tup: *mut BrinTuple;
        let mut off: OffsetNumber = 0; /* uninitialized in the C */

        /*
         * Unless requested to summarize even a partial range, go away now if
         * we think the next range is partial.  Caller would pass true when it
         * is typically run once bulk data loading is done
         * (brin_summarize_new_values), and false when it is typically the
         * result of arbitrarily-scheduled maintenance command (vacuuming).
         */
        if !include_partial && (startBlk.wrapping_add(pagesPerRange) > heapNumBlocks) {
            break;
        }

        CHECK_FOR_INTERRUPTS();

        tup = brinGetTupleForHeapBlock(
            revmap,
            startBlk,
            &raw mut buf,
            &raw mut off,
            null_mut(),
            BUFFER_LOCK_SHARE as c_int,
        );
        if tup.is_null() {
            /* no revmap entry for this heap range. Summarize it. */
            if state.is_null() {
                /* first time through */
                Assert!(indexInfo.is_null());
                state =
                    initialize_brin_buildstate(index, revmap, pagesPerRange, InvalidBlockNumber);
                indexInfo = BuildIndexInfo(index);
            }
            summarize_range(indexInfo, state, heapRel, startBlk, heapNumBlocks);

            /* and re-initialize state for the next range */
            brin_memtuple_initialize((*state).bs_dtuple, (*state).bs_bdesc);

            if !numSummarized.is_null() {
                *numSummarized += 1.0;
            }
        } else {
            if !numExisting.is_null() {
                *numExisting += 1.0;
            }
            LockBuffer(buf, BUFFER_LOCK_UNLOCK);
        }
        startBlk = startBlk.wrapping_add(pagesPerRange);
    }

    if BufferIsValid(buf) {
        ReleaseBuffer(buf);
    }

    /* free resources */
    brinRevmapTerminate(revmap);
    if !state.is_null() {
        terminate_brin_buildstate(state);
        pfree(indexInfo as *mut c_void);
    }
}

/*
 * Given a deformed tuple in the build state, convert it into the on-disk
 * format and insert it into the index, making the revmap point to it.
 */
unsafe fn form_and_insert_tuple(state: *mut BrinBuildState) {
    let tup: *mut BrinTuple;
    let mut size: Size = 0; /* uninitialized in the C */

    tup = brin_form_tuple(
        (*state).bs_bdesc,
        (*state).bs_currRangeStart,
        (*state).bs_dtuple,
        &raw mut size,
    );
    brin_doinsert(
        (*state).bs_irel,
        (*state).bs_pagesPerRange,
        (*state).bs_rmAccess,
        &raw mut (*state).bs_currentInsertBuf,
        (*state).bs_currRangeStart,
        tup,
        size,
    );
    (*state).bs_numtuples += 1.0;

    pfree(tup as *mut c_void);
}

/*
 * Given a deformed tuple in the build state, convert it into the on-disk
 * format and write it to a (shared) tuplesort (the leader will insert it
 * into the index later).
 */
unsafe fn form_and_spill_tuple(state: *mut BrinBuildState) {
    let tup: *mut BrinTuple;
    let mut size: Size = 0; /* uninitialized in the C */

    /* don't insert empty tuples in parallel build */
    if (*(*state).bs_dtuple).bt_empty_range {
        return;
    }

    tup = brin_form_tuple(
        (*state).bs_bdesc,
        (*state).bs_currRangeStart,
        (*state).bs_dtuple,
        &raw mut size,
    );

    /* write the BRIN tuple to the tuplesort */
    tuplesort_putbrintuple((*state).bs_sortstate, tup, size);

    (*state).bs_numtuples += 1.0;

    pfree(tup as *mut c_void);
}

/*
 * Given two deformed tuples, adjust the first one so that it's consistent
 * with the summary values in both.
 */
unsafe fn union_tuples(bdesc: *mut BrinDesc, a: *mut BrinMemTuple, b: *mut BrinTuple) {
    let mut keyno: c_int;
    let db: *mut BrinMemTuple;
    let cxt: MemoryContext;
    let oldcxt: MemoryContext;

    /* Use our own memory context to avoid retail pfree */
    cxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"brin union",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    oldcxt = MemoryContextSwitchTo(cxt);
    db = brin_deform_tuple(bdesc, b, null_mut());
    MemoryContextSwitchTo(oldcxt);

    /*
     * Check if the ranges are empty.
     *
     * If at least one of them is empty, we don't need to call per-key union
     * functions at all. If "b" is empty, we just use "a" as the result (it
     * might be empty fine, but that's fine). If "a" is empty but "b" is not,
     * we use "b" as the result (but we have to copy the data into "a" first).
     *
     * Only when both ranges are non-empty, we actually do the per-key merge.
     */

    /* If "b" is empty - ignore it and just use "a" (even if it's empty etc.). */
    if (*db).bt_empty_range {
        /* skip the per-key merge */
        MemoryContextDelete(cxt);
        return;
    }

    /*
     * Now we know "b" is not empty. If "a" is empty, then "b" is the result.
     * But we need to copy the data from "b" to "a" first, because that's how
     * we pass result out.
     *
     * We have to copy all the global/per-key flags etc. too.
     */
    if (*a).bt_empty_range {
        keyno = 0;
        while keyno < (*(*bdesc).bd_tupdesc).natts {
            let mut i: c_int;
            let col_a: *mut BrinValues = (*a).bt_columns.as_mut_ptr().add(keyno as usize);
            let col_b: *mut BrinValues = (*db).bt_columns.as_mut_ptr().add(keyno as usize);
            let opcinfo: *mut BrinOpcInfo = *(*bdesc).bd_info.as_mut_ptr().add(keyno as usize);

            (*col_a).bv_allnulls = (*col_b).bv_allnulls;
            (*col_a).bv_hasnulls = (*col_b).bv_hasnulls;

            /* If "b" has no data, we're done. */
            if (*col_b).bv_allnulls {
                keyno += 1;
                continue;
            }

            i = 0;
            while i < (*opcinfo).oi_nstored as c_int {
                let typcache: *mut TypeCacheEntry =
                    *(*opcinfo).oi_typcache.as_mut_ptr().add(i as usize);

                *(*col_a).bv_values.add(i as usize) = datumCopy(
                    *(*col_b).bv_values.add(i as usize),
                    (*typcache).typbyval,
                    (*typcache).typlen as c_int,
                );
                i += 1;
            }
            keyno += 1;
        }

        /* "a" started empty, but "b" was not empty, so remember that */
        (*a).bt_empty_range = false;

        /* skip the per-key merge */
        MemoryContextDelete(cxt);
        return;
    }

    /* Now we know neither range is empty. */
    keyno = 0;
    while keyno < (*(*bdesc).bd_tupdesc).natts {
        let unionFn: *mut FmgrInfo;
        let col_a: *mut BrinValues = (*a).bt_columns.as_mut_ptr().add(keyno as usize);
        let col_b: *mut BrinValues = (*db).bt_columns.as_mut_ptr().add(keyno as usize);
        let opcinfo: *mut BrinOpcInfo = *(*bdesc).bd_info.as_mut_ptr().add(keyno as usize);

        if (*opcinfo).oi_regular_nulls {
            /* Does the "b" summary represent any NULL values? */
            let b_has_nulls: bool = (*col_b).bv_hasnulls || (*col_b).bv_allnulls;

            /* Adjust "hasnulls". */
            if !(*col_a).bv_allnulls && b_has_nulls {
                (*col_a).bv_hasnulls = true;
            }

            /* If there are no values in B, there's nothing left to do. */
            if (*col_b).bv_allnulls {
                keyno += 1;
                continue;
            }

            /*
             * Adjust "allnulls".  If A doesn't have values, just copy the
             * values from B into A, and we're done.  We cannot run the
             * operators in this case, because values in A might contain
             * garbage.  Note we already established that B contains values.
             *
             * Also adjust "hasnulls" in order not to forget the summary
             * represents NULL values. This is not redundant with the earlier
             * update, because that only happens when allnulls=false.
             */
            if (*col_a).bv_allnulls {
                let mut i: c_int;

                (*col_a).bv_allnulls = false;
                (*col_a).bv_hasnulls = true;

                i = 0;
                while i < (*opcinfo).oi_nstored as c_int {
                    let typcache: *mut TypeCacheEntry =
                        *(*opcinfo).oi_typcache.as_mut_ptr().add(i as usize);

                    *(*col_a).bv_values.add(i as usize) = datumCopy(
                        *(*col_b).bv_values.add(i as usize),
                        (*typcache).typbyval,
                        (*typcache).typlen as c_int,
                    );
                    i += 1;
                }

                keyno += 1;
                continue;
            }
        }

        unionFn = index_getprocinfo(
            (*bdesc).bd_index,
            (keyno + 1) as AttrNumber,
            BRIN_PROCNUM_UNION as uint16,
        );
        FunctionCall3Coll(
            unionFn,
            *(*(*bdesc).bd_index).rd_indcollation.add(keyno as usize),
            PointerGetDatum(bdesc),
            PointerGetDatum(col_a),
            PointerGetDatum(col_b),
        );
        keyno += 1;
    }

    MemoryContextDelete(cxt);
}

/*
 * brin_vacuum_scan
 *		Do a complete scan of the index during VACUUM.
 *
 * This routine scans the complete index looking for uncataloged index pages,
 * i.e. those that might have been lost due to a crash after index extension
 * and such.
 */
unsafe fn brin_vacuum_scan(idxrel: Relation, strategy: BufferAccessStrategy) {
    let mut p: BlockRangeReadStreamPrivate = core::mem::zeroed(); /* uninitialized in the C */
    let stream: *mut ReadStream;
    let mut buf: Buffer;

    p.current_blocknum = 0;
    p.last_exclusive = RelationGetNumberOfBlocks(idxrel);

    /*
     * It is safe to use batchmode as block_range_read_stream_cb takes no
     * locks.
     */
    stream = read_stream_begin_relation(
        READ_STREAM_MAINTENANCE | READ_STREAM_FULL | READ_STREAM_USE_BATCHING,
        strategy,
        idxrel,
        MAIN_FORKNUM,
        Some(block_range_read_stream_cb),
        (&raw mut p).cast::<c_void>(),
        0,
    );

    /*
     * Scan the index in physical order, and clean up any possible mess in
     * each page.
     */
    loop {
        buf = read_stream_next_buffer(stream, null_mut());
        if buf == InvalidBuffer {
            break;
        }

        CHECK_FOR_INTERRUPTS();

        brin_page_cleanup(idxrel, buf);

        ReleaseBuffer(buf);
    }

    read_stream_end(stream);

    /*
     * Update all upper pages in the index's FSM, as well.  This ensures not
     * only that we propagate leaf-page FSM updates made by brin_page_cleanup,
     * but also that any pre-existing damage or out-of-dateness is repaired.
     */
    FreeSpaceMapVacuum(idxrel);
}

unsafe fn add_values_to_range(
    idxRel: Relation,
    bdesc: *mut BrinDesc,
    dtup: *mut BrinMemTuple,
    values: *const Datum,
    nulls: *const bool,
) -> bool {
    let mut keyno: c_int;

    /* If the range starts empty, we're certainly going to modify it. */
    let mut modified: bool = (*dtup).bt_empty_range;

    /*
     * Compare the key values of the new tuple to the stored index values; our
     * deformed tuple will get updated if the new tuple doesn't fit the
     * original range (note this means we can't break out of the loop early).
     * Make a note of whether this happens, so that we know to insert the
     * modified tuple later.
     */
    keyno = 0;
    while keyno < (*(*bdesc).bd_tupdesc).natts {
        let result: Datum;
        let bval: *mut BrinValues;
        let addValue: *mut FmgrInfo;
        let has_nulls: bool;

        bval = (*dtup).bt_columns.as_mut_ptr().add(keyno as usize);

        /*
         * Does the range have actual NULL values? Either of the flags can be
         * set, but we ignore the state before adding first row.
         *
         * We have to remember this, because we'll modify the flags and we
         * need to know if the range started as empty.
         */
        has_nulls = (!(*dtup).bt_empty_range) && ((*bval).bv_hasnulls || (*bval).bv_allnulls);

        /*
         * If the value we're adding is NULL, handle it locally. Otherwise
         * call the BRIN_PROCNUM_ADDVALUE procedure.
         */
        if (**(*bdesc).bd_info.as_mut_ptr().add(keyno as usize)).oi_regular_nulls
            && *nulls.add(keyno as usize)
        {
            /*
             * If the new value is null, we record that we saw it if it's the
             * first one; otherwise, there's nothing to do.
             */
            if !(*bval).bv_hasnulls {
                (*bval).bv_hasnulls = true;
                modified = true;
            }

            keyno += 1;
            continue;
        }

        addValue = index_getprocinfo(
            idxRel,
            (keyno + 1) as AttrNumber,
            BRIN_PROCNUM_ADDVALUE as uint16,
        );
        result = FunctionCall4Coll(
            addValue,
            *(*idxRel).rd_indcollation.add(keyno as usize),
            PointerGetDatum(bdesc),
            PointerGetDatum(bval),
            *values.add(keyno as usize),
            BoolGetDatum(*nulls.add(keyno as usize)),
        );
        /* if that returned true, we need to insert the updated tuple */
        modified |= DatumGetBool(result);

        /*
         * If the range was had actual NULL values (i.e. did not start empty),
         * make sure we don't forget about the NULL values. Either the
         * allnulls flag is still set to true, or (if the opclass cleared it)
         * we need to set hasnulls=true.
         *
         * XXX This can only happen when the opclass modified the tuple, so
         * the modified flag should be set.
         */
        if has_nulls && !((*bval).bv_hasnulls || (*bval).bv_allnulls) {
            Assert!(modified);
            (*bval).bv_hasnulls = true;
        }
        keyno += 1;
    }

    /*
     * After updating summaries for all the keys, mark it as not empty.
     *
     * If we're actually changing the flag value (i.e. tuple started as
     * empty), we should have modified the tuple. So we should not see empty
     * range that was not modified.
     */
    Assert!(!(*dtup).bt_empty_range || modified);
    (*dtup).bt_empty_range = false;

    modified
}

unsafe fn check_null_keys(bval: *mut BrinValues, nullkeys: *mut ScanKey, nnullkeys: c_int) -> bool {
    let mut keyno: c_int;

    /*
     * First check if there are any IS [NOT] NULL scan keys, and if we're
     * violating them.
     */
    keyno = 0;
    while keyno < nnullkeys {
        let key: ScanKey = *nullkeys.add(keyno as usize);

        Assert!((*key).sk_attno == (*bval).bv_attno);

        /* Handle only IS NULL/IS NOT NULL tests */
        if ((*key).sk_flags & SK_ISNULL) == 0 {
            keyno += 1;
            continue;
        }

        if ((*key).sk_flags & SK_SEARCHNULL) != 0 {
            /* IS NULL scan key, but range has no NULLs */
            if !(*bval).bv_allnulls && !(*bval).bv_hasnulls {
                return false;
            }
        } else if ((*key).sk_flags & SK_SEARCHNOTNULL) != 0 {
            /*
             * For IS NOT NULL, we can only skip ranges that are known to have
             * only nulls.
             */
            if (*bval).bv_allnulls {
                return false;
            }
        } else {
            /*
             * Neither IS NULL nor IS NOT NULL was used; assume all indexable
             * operators are strict and thus return false with NULL value in
             * the scan key.
             */
            return false;
        }
        keyno += 1;
    }

    true
}

/*
 * Create parallel context, and launch workers for leader.
 *
 * buildstate argument should be initialized (with the exception of the
 * tuplesort states, which may later be created based on shared
 * state initially set up here).
 *
 * isconcurrent indicates if operation is CREATE INDEX CONCURRENTLY.
 *
 * request is the target number of parallel worker processes to launch.
 *
 * Sets buildstate's BrinLeader, which caller must use to shut down parallel
 * mode by passing it to _brin_end_parallel() at the very end of its index
 * build.  If not even a single worker process can be launched, this is
 * never set, and caller should proceed with a serial index build.
 */
unsafe fn _brin_begin_parallel(
    buildstate: *mut BrinBuildState,
    heap: Relation,
    index: Relation,
    isconcurrent: bool,
    request: c_int,
) {
    let pcxt: *mut ParallelContext;
    let scantuplesortstates: c_int;
    let snapshot: Snapshot;
    let estbrinshared: Size;
    let estsort: Size;
    let brinshared: *mut BrinShared;
    let sharedsort: *mut Sharedsort;
    let brinleader: *mut BrinLeader = palloc0_object::<BrinLeader>();
    let walusage: *mut WalUsage;
    let bufferusage: *mut BufferUsage;
    #[allow(unused_mut, unused_assignments)]
    /* assigned again only under DISABLE_LEADER_PARTICIPATION */
    let mut leaderparticipates: bool = true;
    let querylen: c_int;

    #[cfg(DISABLE_LEADER_PARTICIPATION)]
    {
        leaderparticipates = false;
    }

    /*
     * Enter parallel mode, and create context for parallel build of brin
     * index
     */
    EnterParallelMode();
    Assert!(request > 0);
    pcxt = CreateParallelContext(
        c"postgres".as_ptr(),
        c"_brin_parallel_build_main".as_ptr(),
        request,
    );

    scantuplesortstates = if leaderparticipates {
        request + 1
    } else {
        request
    };

    /*
     * Prepare for scan of the base relation.  In a normal index build, we use
     * SnapshotAny because we must retrieve all tuples and do our own time
     * qual checks (because we have to index RECENTLY_DEAD tuples).  In a
     * concurrent build, we take a regular MVCC snapshot and index whatever's
     * live according to that.
     */
    if !isconcurrent {
        snapshot = SnapshotAny();
    } else {
        snapshot = RegisterSnapshot(GetTransactionSnapshot());
    }

    /*
     * Estimate size for our own PARALLEL_KEY_BRIN_SHARED workspace.
     */
    estbrinshared = _brin_parallel_estimate_shared(heap, snapshot);
    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, estbrinshared);
    estsort = tuplesort_estimate_shared(scantuplesortstates);
    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, estsort);

    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 2);

    /*
     * Estimate space for WalUsage and BufferUsage -- PARALLEL_KEY_WAL_USAGE
     * and PARALLEL_KEY_BUFFER_USAGE.
     *
     * If there are no extensions loaded that care, we could skip this.  We
     * have no way of knowing whether anyone's looking at pgWalUsage or
     * pgBufferUsage, so do it unconditionally.
     */
    shm_toc_estimate_chunk(
        &raw mut (*pcxt).estimator,
        mul_size(size_of::<WalUsage>(), (*pcxt).nworkers as Size),
    );
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
    shm_toc_estimate_chunk(
        &raw mut (*pcxt).estimator,
        mul_size(size_of::<BufferUsage>(), (*pcxt).nworkers as Size),
    );
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);

    /* Finally, estimate PARALLEL_KEY_QUERY_TEXT space */
    if !debug_query_string.is_null() {
        querylen = strlen(debug_query_string) as c_int;
        shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, querylen.wrapping_add(1) as Size);
        shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
    } else {
        querylen = 0; /* keep compiler quiet */
    }

    /* Everyone's had a chance to ask for space, so now create the DSM */
    InitializeParallelDSM(pcxt);

    /* If no DSM segment was available, back out (do serial build) */
    if (*pcxt).seg.is_null() {
        if IsMVCCSnapshot(snapshot) {
            UnregisterSnapshot(snapshot);
        }
        DestroyParallelContext(pcxt);
        ExitParallelMode();
        return;
    }

    /* Store shared build state, for which we reserved space */
    brinshared = shm_toc_allocate((*pcxt).toc, estbrinshared) as *mut BrinShared;
    /* Initialize immutable state */
    (*brinshared).heaprelid = RelationGetRelid(heap);
    (*brinshared).indexrelid = RelationGetRelid(index);
    (*brinshared).isconcurrent = isconcurrent;
    (*brinshared).scantuplesortstates = scantuplesortstates;
    (*brinshared).pagesPerRange = (*buildstate).bs_pagesPerRange;
    (*brinshared).queryid = pgstat_get_my_query_id();
    ConditionVariableInit(&raw mut (*brinshared).workersdonecv);
    SpinLockInit(&raw mut (*brinshared).mutex);

    /* Initialize mutable state */
    (*brinshared).nparticipantsdone = 0;
    (*brinshared).reltuples = 0.0;
    (*brinshared).indtuples = 0.0;

    table_parallelscan_initialize(heap, ParallelTableScanFromBrinShared(brinshared), snapshot);

    /*
     * Store shared tuplesort-private state, for which we reserved space.
     * Then, initialize opaque state using tuplesort routine.
     */
    sharedsort = shm_toc_allocate((*pcxt).toc, estsort) as *mut Sharedsort;
    tuplesort_initialize_shared(sharedsort, scantuplesortstates, (*pcxt).seg);

    /*
     * Store shared tuplesort-private state, for which we reserved space.
     * Then, initialize opaque state using tuplesort routine.
     */
    shm_toc_insert(
        (*pcxt).toc,
        PARALLEL_KEY_BRIN_SHARED,
        brinshared as *mut c_void,
    );
    shm_toc_insert(
        (*pcxt).toc,
        PARALLEL_KEY_TUPLESORT,
        sharedsort as *mut c_void,
    );

    /* Store query string for workers */
    if !debug_query_string.is_null() {
        let sharedquery: *mut c_char;

        sharedquery =
            shm_toc_allocate((*pcxt).toc, querylen.wrapping_add(1) as Size) as *mut c_char;
        memcpy(
            sharedquery as *mut c_void,
            debug_query_string as *const c_void,
            querylen.wrapping_add(1) as usize,
        );
        shm_toc_insert(
            (*pcxt).toc,
            PARALLEL_KEY_QUERY_TEXT,
            sharedquery as *mut c_void,
        );
    }

    /*
     * Allocate space for each worker's WalUsage and BufferUsage; no need to
     * initialize.
     */
    walusage = shm_toc_allocate(
        (*pcxt).toc,
        mul_size(size_of::<WalUsage>(), (*pcxt).nworkers as Size),
    ) as *mut WalUsage;
    shm_toc_insert((*pcxt).toc, PARALLEL_KEY_WAL_USAGE, walusage as *mut c_void);
    bufferusage = shm_toc_allocate(
        (*pcxt).toc,
        mul_size(size_of::<BufferUsage>(), (*pcxt).nworkers as Size),
    ) as *mut BufferUsage;
    shm_toc_insert(
        (*pcxt).toc,
        PARALLEL_KEY_BUFFER_USAGE,
        bufferusage as *mut c_void,
    );

    /* Launch workers, saving status for leader/caller */
    LaunchParallelWorkers(pcxt);
    (*brinleader).pcxt = pcxt;
    (*brinleader).nparticipanttuplesorts = (*pcxt).nworkers_launched;
    if leaderparticipates {
        (*brinleader).nparticipanttuplesorts += 1;
    }
    (*brinleader).brinshared = brinshared;
    (*brinleader).sharedsort = sharedsort;
    (*brinleader).snapshot = snapshot;
    (*brinleader).walusage = walusage;
    (*brinleader).bufferusage = bufferusage;

    /* If no workers were successfully launched, back out (do serial build) */
    if (*pcxt).nworkers_launched == 0 {
        _brin_end_parallel(brinleader, null_mut());
        return;
    }

    /* Save leader state now that it's clear build will be parallel */
    (*buildstate).bs_leader = brinleader;

    /* Join heap scan ourselves */
    if leaderparticipates {
        _brin_leader_participate_as_worker(buildstate, heap, index);
    }

    /*
     * Caller needs to wait for all launched workers when we return.  Make
     * sure that the failure-to-start case will not hang forever.
     */
    WaitForParallelWorkersToAttach(pcxt);
}

/*
 * Shut down workers, destroy parallel context, and end parallel mode.
 */
#[allow(unused_variables)] /* state is unused, as in the C */
unsafe fn _brin_end_parallel(brinleader: *mut BrinLeader, state: *mut BrinBuildState) {
    let mut i: c_int;

    /* Shutdown worker processes */
    WaitForParallelWorkersToFinish((*brinleader).pcxt);

    /*
     * Next, accumulate WAL usage.  (This must wait for the workers to finish,
     * or we might get incomplete data.)
     */
    i = 0;
    while i < (*(*brinleader).pcxt).nworkers_launched {
        InstrAccumParallelQuery(
            (*brinleader).bufferusage.add(i as usize),
            (*brinleader).walusage.add(i as usize),
        );
        i += 1;
    }

    /* Free last reference to MVCC snapshot, if one was used */
    if IsMVCCSnapshot((*brinleader).snapshot) {
        UnregisterSnapshot((*brinleader).snapshot);
    }
    DestroyParallelContext((*brinleader).pcxt);
    ExitParallelMode();
}

/*
 * Within leader, wait for end of heap scan.
 *
 * When called, parallel heap scan started by _brin_begin_parallel() will
 * already be underway within worker processes (when leader participates
 * as a worker, we should end up here just as workers are finishing).
 *
 * Returns the total number of heap tuples scanned.
 */
unsafe fn _brin_parallel_heapscan(state: *mut BrinBuildState) -> f64 {
    let brinshared: *mut BrinShared = (*(*state).bs_leader).brinshared;
    let nparticipanttuplesorts: c_int;

    nparticipanttuplesorts = (*(*state).bs_leader).nparticipanttuplesorts;
    loop {
        SpinLockAcquire(&raw mut (*brinshared).mutex);
        if (*brinshared).nparticipantsdone == nparticipanttuplesorts {
            /* copy the data into leader state */
            (*state).bs_reltuples = (*brinshared).reltuples;
            (*state).bs_numtuples = (*brinshared).indtuples;

            SpinLockRelease(&raw mut (*brinshared).mutex);
            break;
        }
        SpinLockRelease(&raw mut (*brinshared).mutex);

        ConditionVariableSleep(
            &raw mut (*brinshared).workersdonecv,
            WAIT_EVENT_PARALLEL_CREATE_INDEX_SCAN as uint32,
        );
    }

    ConditionVariableCancelSleep();

    (*state).bs_reltuples
}

/*
 * Within leader, wait for end of heap scan and merge per-worker results.
 *
 * After waiting for all workers to finish, merge the per-worker results into
 * the complete index. The results from each worker are sorted by block number
 * (start of the page range). While combining the per-worker results we merge
 * summaries for the same page range, and also fill-in empty summaries for
 * ranges without any tuples.
 *
 * Returns the total number of heap tuples scanned.
 */
#[allow(clippy::manual_is_multiple_of)] /* the C's "%" in an Assert */
unsafe fn _brin_parallel_merge(state: *mut BrinBuildState) -> f64 {
    let mut btup: *mut BrinTuple;
    let mut memtuple: *mut BrinMemTuple;
    let mut tuplen: Size = 0; /* uninitialized in the C */
    let mut prevblkno: BlockNumber = InvalidBlockNumber;
    let rangeCxt: MemoryContext;
    let oldCxt: MemoryContext;
    let reltuples: f64;

    /* wait for workers to scan table and produce partial results */
    reltuples = _brin_parallel_heapscan(state);

    /* do the actual sort in the leader */
    tuplesort_performsort((*state).bs_sortstate);

    /*
     * Initialize BrinMemTuple we'll use to union summaries from workers (in
     * case they happened to produce parts of the same page range).
     */
    memtuple = brin_new_memtuple((*state).bs_bdesc);

    /*
     * Create a memory context we'll reset to combine results for a single
     * page range (received from the workers). We don't expect huge number of
     * overlaps under regular circumstances, because for large tables the
     * chunk size is likely larger than the BRIN page range), but it can
     * happen, and the union functions may do all kinds of stuff. So we better
     * reset the context once in a while.
     */
    rangeCxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"brin union",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    oldCxt = MemoryContextSwitchTo(rangeCxt);

    /*
     * Read the BRIN tuples from the shared tuplesort, sorted by block number.
     * That probably gives us an index that is cheaper to scan, thanks to
     * mostly getting data from the same index page as before.
     */
    loop {
        btup = tuplesort_getbrintuple((*state).bs_sortstate, &raw mut tuplen, true);
        if btup.is_null() {
            break;
        }

        /* Ranges should be multiples of pages_per_range for the index. */
        Assert!((*btup).bt_blkno % (*(*(*state).bs_leader).brinshared).pagesPerRange == 0);

        /*
         * Do we need to union summaries for the same page range?
         *
         * If this is the first brin tuple we read, then just deform it into
         * the memtuple, and continue with the next one from tuplesort. We
         * however may need to insert empty summaries into the index.
         *
         * If it's the same block as the last we saw, we simply union the brin
         * tuple into it, and we're done - we don't even need to insert empty
         * ranges, because that was done earlier when we saw the first brin
         * tuple (for this range).
         *
         * Finally, if it's not the first brin tuple, and it's not the same
         * page range, we need to do the insert and then deform the tuple into
         * the memtuple. Then we'll insert empty ranges before the new brin
         * tuple, if needed.
         */
        if prevblkno == InvalidBlockNumber {
            /* First brin tuples, just deform into memtuple. */
            memtuple = brin_deform_tuple((*state).bs_bdesc, btup, memtuple);

            /* continue to insert empty pages before thisblock */
        } else if (*memtuple).bt_blkno == (*btup).bt_blkno {
            /*
             * Not the first brin tuple, but same page range as the previous
             * one, so we can merge it into the memtuple.
             */
            union_tuples((*state).bs_bdesc, memtuple, btup);
            continue;
        } else {
            let tmp: *mut BrinTuple;
            let mut len: Size = 0; /* uninitialized in the C */

            /*
             * We got brin tuple for a different page range, so form a brin
             * tuple from the memtuple, insert it, and re-init the memtuple
             * from the new brin tuple.
             */
            tmp = brin_form_tuple(
                (*state).bs_bdesc,
                (*memtuple).bt_blkno,
                memtuple,
                &raw mut len,
            );

            brin_doinsert(
                (*state).bs_irel,
                (*state).bs_pagesPerRange,
                (*state).bs_rmAccess,
                &raw mut (*state).bs_currentInsertBuf,
                (*tmp).bt_blkno,
                tmp,
                len,
            );

            /*
             * Reset the per-output-range context. This frees all the memory
             * possibly allocated by the union functions, and also the BRIN
             * tuple we just formed and inserted.
             */
            MemoryContextReset(rangeCxt);

            memtuple = brin_deform_tuple((*state).bs_bdesc, btup, memtuple);

            /* continue to insert empty pages before thisblock */
        }

        /* Fill empty ranges for all ranges missing in the tuplesort. */
        brin_fill_empty_ranges(state, prevblkno, (*btup).bt_blkno);

        prevblkno = (*btup).bt_blkno;
    }

    tuplesort_end((*state).bs_sortstate);

    /* Fill the BRIN tuple for the last page range with data. */
    if prevblkno != InvalidBlockNumber {
        let tmp: *mut BrinTuple;
        let mut len: Size = 0; /* uninitialized in the C */

        tmp = brin_form_tuple(
            (*state).bs_bdesc,
            (*memtuple).bt_blkno,
            memtuple,
            &raw mut len,
        );

        brin_doinsert(
            (*state).bs_irel,
            (*state).bs_pagesPerRange,
            (*state).bs_rmAccess,
            &raw mut (*state).bs_currentInsertBuf,
            (*tmp).bt_blkno,
            tmp,
            len,
        );

        pfree(tmp as *mut c_void);
    }

    /* Fill empty ranges at the end, for all ranges missing in the tuplesort. */
    brin_fill_empty_ranges(state, prevblkno, (*state).bs_maxRangeStart);

    /*
     * Switch back to the original memory context, and destroy the one we
     * created to isolate the union_tuple calls.
     */
    MemoryContextSwitchTo(oldCxt);
    MemoryContextDelete(rangeCxt);

    reltuples
}

/*
 * Returns size of shared memory required to store state for a parallel
 * brin index build based on the snapshot its parallel scan will use.
 */
unsafe fn _brin_parallel_estimate_shared(heap: Relation, snapshot: Snapshot) -> Size {
    /* c.f. shm_toc_allocate as to why BUFFERALIGN is used */
    add_size(
        BUFFERALIGN(size_of::<BrinShared>()),
        table_parallelscan_estimate(heap, snapshot),
    )
}

/*
 * Within leader, participate as a parallel worker.
 */
unsafe fn _brin_leader_participate_as_worker(
    buildstate: *mut BrinBuildState,
    heap: Relation,
    index: Relation,
) {
    let brinleader: *mut BrinLeader = (*buildstate).bs_leader;
    let sortmem: c_int;

    /*
     * Might as well use reliable figure when doling out maintenance_work_mem
     * (when requested number of workers were not launched, this will be
     * somewhat higher than it is for other workers).
     */
    sortmem = maintenance_work_mem / (*brinleader).nparticipanttuplesorts;

    /* Perform work common to all participants */
    _brin_parallel_scan_and_build(
        buildstate,
        (*brinleader).brinshared,
        (*brinleader).sharedsort,
        heap,
        index,
        sortmem,
        true,
    );
}

/*
 * Perform a worker's portion of a parallel sort.
 *
 * This generates a tuplesort for the worker portion of the table.
 *
 * sortmem is the amount of working memory to use within each worker,
 * expressed in KBs.
 *
 * When this returns, workers are done, and need only release resources.
 */
#[allow(unused_variables)] /* progress is unused, as in the C */
unsafe fn _brin_parallel_scan_and_build(
    state: *mut BrinBuildState,
    brinshared: *mut BrinShared,
    sharedsort: *mut Sharedsort,
    heap: Relation,
    index: Relation,
    sortmem: c_int,
    progress: bool,
) {
    let coordinate: SortCoordinate;
    let scan: TableScanDesc;
    let reltuples: f64;
    let indexInfo: *mut IndexInfo;

    /* Initialize local tuplesort coordination state */
    coordinate = palloc0_object::<SortCoordinateData>();
    (*coordinate).isWorker = true;
    (*coordinate).nParticipants = -1;
    (*coordinate).sharedsort = sharedsort;

    /* Begin "partial" tuplesort */
    (*state).bs_sortstate = tuplesort_begin_index_brin(sortmem, coordinate, TUPLESORT_NONE);

    /* Join parallel scan */
    indexInfo = BuildIndexInfo(index);
    (*indexInfo).ii_Concurrent = (*brinshared).isconcurrent;

    scan = table_beginscan_parallel(
        heap,
        ParallelTableScanFromBrinShared(brinshared),
        SO_NONE as uint32,
    );

    reltuples = table_index_build_scan(
        heap,
        index,
        indexInfo,
        true,
        true,
        Some(brinbuildCallbackParallel),
        state as *mut c_void,
        scan,
    );

    /* insert the last item */
    form_and_spill_tuple(state);

    /* sort the BRIN ranges built by this worker */
    tuplesort_performsort((*state).bs_sortstate);

    (*state).bs_reltuples += reltuples;

    /*
     * Done.  Record ambuild statistics.
     */
    SpinLockAcquire(&raw mut (*brinshared).mutex);
    (*brinshared).nparticipantsdone += 1;
    (*brinshared).reltuples += (*state).bs_reltuples;
    (*brinshared).indtuples += (*state).bs_numtuples;
    SpinLockRelease(&raw mut (*brinshared).mutex);

    /* Notify leader */
    ConditionVariableSignal(&raw mut (*brinshared).workersdonecv);

    tuplesort_end((*state).bs_sortstate);
}

/*
 * Perform work within a launched parallel process.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _brin_parallel_build_main(seg: *mut dsm_segment, toc: *mut shm_toc) {
    let sharedquery: *mut c_char;
    let brinshared: *mut BrinShared;
    let sharedsort: *mut Sharedsort;
    let buildstate: *mut BrinBuildState;
    let heapRel: Relation;
    let indexRel: Relation;
    let heapLockmode: LOCKMODE;
    let indexLockmode: LOCKMODE;
    let walusage: *mut WalUsage;
    let bufferusage: *mut BufferUsage;
    let sortmem: c_int;

    /*
     * The only possible status flag that can be set to the parallel worker is
     * PROC_IN_SAFE_IC.
     */
    Assert!(((*MyProc).statusFlags == 0) || ((*MyProc).statusFlags as c_int == PROC_IN_SAFE_IC));

    /* Set debug_query_string for individual workers first */
    sharedquery = shm_toc_lookup(toc, PARALLEL_KEY_QUERY_TEXT, true) as *mut c_char;
    debug_query_string = sharedquery;

    /* Report the query string from leader */
    pgstat_report_activity(STATE_RUNNING, debug_query_string);

    /* Look up brin shared state */
    brinshared = shm_toc_lookup(toc, PARALLEL_KEY_BRIN_SHARED, false) as *mut BrinShared;

    /* Open relations using lock modes known to be obtained by index.c */
    if !(*brinshared).isconcurrent {
        heapLockmode = ShareLock as LOCKMODE;
        indexLockmode = AccessExclusiveLock as LOCKMODE;
    } else {
        heapLockmode = ShareUpdateExclusiveLock as LOCKMODE;
        indexLockmode = RowExclusiveLock as LOCKMODE;
    }

    /* Track query ID */
    pgstat_report_query_id((*brinshared).queryid, false);

    /* Open relations within worker */
    heapRel = table_open((*brinshared).heaprelid, heapLockmode);
    indexRel = index_open((*brinshared).indexrelid, indexLockmode);

    buildstate = initialize_brin_buildstate(
        indexRel,
        null_mut(),
        (*brinshared).pagesPerRange,
        InvalidBlockNumber,
    );

    /* Look up shared state private to tuplesort.c */
    sharedsort = shm_toc_lookup(toc, PARALLEL_KEY_TUPLESORT, false) as *mut Sharedsort;
    tuplesort_attach_shared(sharedsort, seg);

    /* Prepare to track buffer usage during parallel execution */
    InstrStartParallelQuery();

    /*
     * Might as well use reliable figure when doling out maintenance_work_mem
     * (when requested number of workers were not launched, this will be
     * somewhat higher than it is for other workers).
     */
    sortmem = maintenance_work_mem / (*brinshared).scantuplesortstates;

    _brin_parallel_scan_and_build(
        buildstate, brinshared, sharedsort, heapRel, indexRel, sortmem, false,
    );

    /* Report WAL/buffer usage during parallel execution */
    bufferusage = shm_toc_lookup(toc, PARALLEL_KEY_BUFFER_USAGE, false) as *mut BufferUsage;
    walusage = shm_toc_lookup(toc, PARALLEL_KEY_WAL_USAGE, false) as *mut WalUsage;
    InstrEndParallelQuery(
        bufferusage.offset(ParallelWorkerNumber as isize),
        walusage.offset(ParallelWorkerNumber as isize),
    );

    index_close(indexRel, indexLockmode);
    table_close(heapRel, heapLockmode);
}

/*
 * brin_build_empty_tuple
 *		Maybe initialize a BRIN tuple representing empty range.
 *
 * Returns a BRIN tuple representing an empty page range starting at the
 * specified block number. The empty tuple is initialized only once, when it's
 * needed for the first time, stored in the memory context bs_context to ensure
 * proper life span, and reused on following calls. All empty tuples are
 * exactly the same except for the bt_blkno field, which is set to the value
 * in blkno parameter.
 */
unsafe fn brin_build_empty_tuple(state: *mut BrinBuildState, blkno: BlockNumber) {
    /* First time an empty tuple is requested? If yes, initialize it. */
    if (*state).bs_emptyTuple.is_null() {
        let oldcxt: MemoryContext;
        let dtuple: *mut BrinMemTuple = brin_new_memtuple((*state).bs_bdesc);

        /* Allocate the tuple in context for the whole index build. */
        oldcxt = MemoryContextSwitchTo((*state).bs_context);

        (*state).bs_emptyTuple = brin_form_tuple(
            (*state).bs_bdesc,
            blkno,
            dtuple,
            &raw mut (*state).bs_emptyTupleLen,
        );

        MemoryContextSwitchTo(oldcxt);
    } else {
        /* If we already have an empty tuple, just update the block. */
        (*(*state).bs_emptyTuple).bt_blkno = blkno;
    }
}

/*
 * brin_fill_empty_ranges
 *		Add BRIN index tuples representing empty page ranges.
 *
 * prevRange/nextRange determine for which page ranges to add empty summaries.
 * Both boundaries are exclusive, i.e. only ranges starting at blkno for which
 * (prevRange < blkno < nextRange) will be added to the index.
 *
 * If prevRange is InvalidBlockNumber, this means there was no previous page
 * range (i.e. the first empty range to add is for blkno=0).
 *
 * The empty tuple is built only once, and then reused for all future calls.
 */
unsafe fn brin_fill_empty_ranges(
    state: *mut BrinBuildState,
    prevRange: BlockNumber,
    nextRange: BlockNumber,
) {
    let mut blkno: BlockNumber;

    /*
     * If we already summarized some ranges, we need to start with the next
     * one. Otherwise start from the first range of the table.
     */
    blkno = if prevRange == InvalidBlockNumber {
        0
    } else {
        prevRange.wrapping_add((*state).bs_pagesPerRange)
    };

    /* Generate empty ranges until we hit the next non-empty range. */
    while blkno < nextRange {
        /* Did we already build the empty tuple? If not, do it now. */
        brin_build_empty_tuple(state, blkno);

        brin_doinsert(
            (*state).bs_irel,
            (*state).bs_pagesPerRange,
            (*state).bs_rmAccess,
            &raw mut (*state).bs_currentInsertBuf,
            blkno,
            (*state).bs_emptyTuple,
            (*state).bs_emptyTupleLen,
        );

        /* try next page range */
        blkno = blkno.wrapping_add((*state).bs_pagesPerRange);
    }
}
