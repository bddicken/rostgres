/*-------------------------------------------------------------------------
 *
 * indexam.rs
 *	  general index access method routines
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/index/indexam.rs
 *
 * INTERFACE ROUTINES
 *		index_open		- open an index relation by relation OID
 *		index_close		- close an index relation
 *		index_beginscan - start a scan of an index with amgettuple
 *		index_beginscan_bitmap - start a scan of an index with amgetbitmap
 *		index_rescan	- restart a scan of an index
 *		index_endscan	- end a scan
 *		index_insert	- insert an index tuple into a relation
 *		index_markpos	- mark a scan position
 *		index_restrpos	- restore a scan position
 *		index_parallelscan_estimate - estimate shared memory for parallel scan
 *		index_parallelscan_initialize - initialize parallel scan
 *		index_parallelrescan  - (re)start a parallel scan of an index
 *		index_beginscan_parallel - join parallel index scan
 *		index_getnext_tid	- get the next TID from a scan
 *		index_fetch_heap		- get the scan's next heap tuple
 *		index_getnext_slot	- get the next tuple from a scan
 *		index_getbitmap - get all tuples from a scan
 *		index_bulk_delete	- bulk deletion of index tuples
 *		index_vacuum_cleanup	- post-deletion cleanup of an index
 *		index_can_return	- does index support index-only scans?
 *		index_getprocid - get a support procedure OID
 *		index_getprocinfo - get a support procedure's lookup info
 *
 * NOTES
 *		This file contains the index_ routines which used
 *		to be a scattered collection of stuff in access/genam.
 *
 * Ported from indexam.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(index_open(_, _));
pg_check_decl!(try_index_open(_, _));
pg_check_decl!(index_close(_, _));
pg_check_decl!(index_insert(_, _, _, _, _, _, _, _));
pg_check_decl!(index_insert_cleanup(_, _));
pg_check_decl!(index_beginscan(_, _, _, _, _, _, _));
pg_check_decl!(index_beginscan_bitmap(_, _, _, _));
pg_check_decl!(index_rescan(_, _, _, _, _));
pg_check_decl!(index_endscan(_));
pg_check_decl!(index_markpos(_));
pg_check_decl!(index_restrpos(_));
pg_check_decl!(index_parallelscan_estimate(_, _, _, _));
pg_check_decl!(index_parallelscan_initialize(_, _, _, _));
pg_check_decl!(index_parallelrescan(_));
pg_check_decl!(index_beginscan_parallel(_, _, _, _, _, _, _));
pg_check_decl!(index_getnext_tid(_, _));
pg_check_decl!(index_fetch_heap(_, _));
pg_check_decl!(index_getnext_slot(_, _, _));
pg_check_decl!(index_getbitmap(_, _));
pg_check_decl!(index_bulk_delete(_, _, _, _));
pg_check_decl!(index_vacuum_cleanup(_, _));
pg_check_decl!(index_can_return(_, _));
pg_check_decl!(index_getprocid(_, _, _));
pg_check_decl!(index_getprocinfo(_, _, _));
pg_check_decl!(index_store_float8_orderby_distances(_, _, _, _));
pg_check_decl!(index_opclass_options(_, _, _, _));

/* ----------------------------------------------------------------
 *					macros used in index_ routines
 *
 * Note: the ReindexIsProcessingIndex() check in RELATION_CHECKS is there
 * to check that we don't try to scan or do retail insertions into an index
 * that is currently being rebuilt or pending rebuild.  This helps to catch
 * things that don't work when reindexing system catalogs, as well as prevent
 * user errors like index expressions that access their own tables.  The check
 * doesn't prevent the actual rebuild because we don't use RELATION_CHECKS
 * when calling the index AM's ambuild routine, and there is no reason for
 * ambuild to call its subsidiary routines through this file.
 * ----------------------------------------------------------------
 */
/*
 * #define RELATION_CHECKS \
 * do { \
 * 	Assert(RelationIsValid(indexRelation)); \
 * 	Assert(indexRelation->rd_indam); \
 * 	if (unlikely(ReindexIsProcessingIndex(RelationGetRelid(indexRelation)))) \
 * 		ereport(ERROR, \
 * 				(errcode(ERRCODE_FEATURE_NOT_SUPPORTED), \
 * 				 errmsg("cannot access index \"%s\" while it is being reindexed", \
 * 						RelationGetRelationName(indexRelation)))); \
 * } while(0)
 *
 * Macros, so that an error names the function they are used in (its
 * pg_func!), as the C's __func__ does.  The C macros use the caller's
 * variable indexRelation (or scan) by name; Rust's macro hygiene does not
 * let a macro see a local of its caller, so the caller passes it:
 * RELATION_CHECKS!(indexRelation), CHECK_REL_PROCEDURE!(indexRelation, aminsert).
 */
macro_rules! RELATION_CHECKS {
    ($indexRelation:expr) => {
        Assert!(RelationIsValid($indexRelation));
        Assert!(!(*$indexRelation).rd_indam.is_null());
        if unlikely(ReindexIsProcessingIndex(RelationGetRelid($indexRelation))) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot access index \"%s\" while it is being reindexed",
                    RelationGetRelationName($indexRelation)
                )
            );
        }
    };
}

/*
 * #define SCAN_CHECKS \
 * ( \
 * 	AssertMacro(scan), \
 * 	AssertMacro(RelationIsValid(scan->indexRelation)), \
 * 	AssertMacro(scan->indexRelation->rd_indam) \
 * )
 */
macro_rules! SCAN_CHECKS {
    ($scan:expr) => {
        Assert!(!$scan.is_null());
        Assert!(RelationIsValid((*$scan).indexRelation));
        Assert!(!(*(*$scan).indexRelation).rd_indam.is_null());
    };
}

/*
 * #define CHECK_REL_PROCEDURE(pname) \
 * do { \
 * 	if (indexRelation->rd_indam->pname == NULL) \
 * 		elog(ERROR, "function \"%s\" is not defined for index \"%s\"", \
 * 			 CppAsString(pname), RelationGetRelationName(indexRelation)); \
 * } while(0)
 *
 * CppAsString(pname) is the field's name as a string: stringify!.
 */
macro_rules! CHECK_REL_PROCEDURE {
    ($indexRelation:expr, $pname:ident) => {
        if (*(*$indexRelation).rd_indam).$pname.is_none() {
            elog!(
                ERROR,
                "function \"%s\" is not defined for index \"%s\"",
                ::core::concat!(::core::stringify!($pname), "\0")
                    .as_ptr()
                    .cast::<c_char>(),
                RelationGetRelationName($indexRelation)
            );
        }
    };
}

/*
 * #define CHECK_SCAN_PROCEDURE(pname) \
 * do { \
 * 	if (scan->indexRelation->rd_indam->pname == NULL) \
 * 		elog(ERROR, "function \"%s\" is not defined for index \"%s\"", \
 * 			 CppAsString(pname), RelationGetRelationName(scan->indexRelation)); \
 * } while(0)
 */
macro_rules! CHECK_SCAN_PROCEDURE {
    ($scan:expr, $pname:ident) => {
        if (*(*(*$scan).indexRelation).rd_indam).$pname.is_none() {
            elog!(
                ERROR,
                "function \"%s\" is not defined for index \"%s\"",
                ::core::concat!(::core::stringify!($pname), "\0")
                    .as_ptr()
                    .cast::<c_char>(),
                RelationGetRelationName((*$scan).indexRelation)
            );
        }
    };
}

/* ----------------------------------------------------------------
 *				   index_ interface functions
 * ----------------------------------------------------------------
 */

/* ----------------
 *		index_open - open an index relation by relation OID
 *
 *		If lockmode is not "NoLock", the specified kind of lock is
 *		obtained on the index.  (Generally, NoLock should only be
 *		used if the caller knows it has some appropriate lock on the
 *		index already.)
 *
 *		An error is raised if the index does not exist.
 *
 *		This is a convenience routine adapted for indexscan use.
 *		Some callers may prefer to use relation_open directly.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_open(relationId: Oid, lockmode: LOCKMODE) -> Relation {
    let r: Relation;

    r = relation_open(relationId, lockmode);

    validate_relation_as_index(r);

    r
}

/* ----------------
 *		try_index_open - open an index relation by relation OID
 *
 *		Same as index_open, except return NULL instead of failing
 *		if the relation does not exist.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn try_index_open(relationId: Oid, lockmode: LOCKMODE) -> Relation {
    let r: Relation;

    r = try_relation_open(relationId, lockmode);

    /* leave if index does not exist */
    if r.is_null() {
        return null_mut();
    }

    validate_relation_as_index(r);

    r
}

/* ----------------
 *		index_close - close an index relation
 *
 *		If lockmode is not "NoLock", we then release the specified lock.
 *
 *		Note that it is often sensible to hold a lock beyond index_close;
 *		in that case, the lock is released automatically at xact end.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_close(relation: Relation, lockmode: LOCKMODE) {
    let mut relid: LockRelId = (*relation).rd_lockInfo.lockRelId;

    Assert!(lockmode >= NoLock as LOCKMODE && lockmode < MAX_LOCKMODES as LOCKMODE);

    /* The relcache does the real work... */
    RelationClose(relation);

    if lockmode != NoLock as LOCKMODE {
        UnlockRelationId(&raw mut relid, lockmode);
    }
}

/* ----------------
 *		validate_relation_as_index
 *
 *		Make sure relkind is an index or a partitioned index.
 * ----------------
 */
#[inline(always)]
unsafe fn validate_relation_as_index(r: Relation) {
    pg_func!(validate_relation_as_index);
    if (*(*r).rd_rel).relkind != RELKIND_INDEX as c_char
        && (*(*r).rd_rel).relkind != RELKIND_PARTITIONED_INDEX as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not an index", RelationGetRelationName(r))
        );
    }
}

/* ----------------
 *		index_insert - insert an index tuple into a relation
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_insert(
    indexRelation: Relation,
    values: *mut Datum,
    isnull: *mut bool,
    heap_t_ctid: ItemPointer,
    heapRelation: Relation,
    checkUnique: IndexUniqueCheck,
    indexUnchanged: bool,
    indexInfo: *mut IndexInfo,
) -> bool {
    pg_func!(index_insert);
    RELATION_CHECKS!(indexRelation);
    CHECK_REL_PROCEDURE!(indexRelation, aminsert);

    if !(*(*indexRelation).rd_indam).ampredlocks {
        CheckForSerializableConflictIn(indexRelation, null_mut(), InvalidBlockNumber);
    }

    (*(*indexRelation).rd_indam).aminsert.unwrap_unchecked()(
        indexRelation,
        values,
        isnull,
        heap_t_ctid,
        heapRelation,
        checkUnique,
        indexUnchanged,
        indexInfo,
    )
}

/* -------------------------
 *		index_insert_cleanup - clean up after all index inserts are done
 * -------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_insert_cleanup(indexRelation: Relation, indexInfo: *mut IndexInfo) {
    pg_func!(index_insert_cleanup);
    RELATION_CHECKS!(indexRelation);

    if (*(*indexRelation).rd_indam).aminsertcleanup.is_some() {
        (*(*indexRelation).rd_indam)
            .aminsertcleanup
            .unwrap_unchecked()(indexRelation, indexInfo);
    }
}

/*
 * index_beginscan - start a scan of an index with amgettuple
 *
 * Caller must be holding suitable locks on the heap and the index.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_beginscan(
    heapRelation: Relation,
    indexRelation: Relation,
    snapshot: Snapshot,
    instrument: *mut IndexScanInstrumentation,
    nkeys: c_int,
    norderbys: c_int,
    flags: uint32,
) -> IndexScanDesc {
    pg_func!(index_beginscan);
    let scan: IndexScanDesc;

    Assert!(snapshot != InvalidSnapshot);

    /* Check that a historic snapshot is not used for non-catalog tables */
    if IsHistoricMVCCSnapshot(snapshot) && !RelationIsAccessibleInLogicalDecoding(heapRelation) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TRANSACTION_STATE),
            errmsg!(
                "cannot query non-catalog table \"%s\" during logical decoding",
                RelationGetRelationName(heapRelation)
            )
        );
    }

    scan = index_beginscan_internal(indexRelation, nkeys, norderbys, snapshot, null_mut(), false);

    /*
     * Save additional parameters into the scandesc.  Everything else was set
     * up by RelationGetIndexScan.
     */
    (*scan).heapRelation = heapRelation;
    (*scan).xs_snapshot = snapshot;
    (*scan).instrument = instrument;

    /* prepare to fetch index matches from table */
    (*scan).xs_heapfetch = table_index_fetch_begin(heapRelation, flags);

    scan
}

/*
 * index_beginscan_bitmap - start a scan of an index with amgetbitmap
 *
 * As above, caller had better be holding some lock on the parent heap
 * relation, even though it's not explicitly mentioned here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_beginscan_bitmap(
    indexRelation: Relation,
    snapshot: Snapshot,
    instrument: *mut IndexScanInstrumentation,
    nkeys: c_int,
) -> IndexScanDesc {
    let scan: IndexScanDesc;

    Assert!(snapshot != InvalidSnapshot);

    scan = index_beginscan_internal(indexRelation, nkeys, 0, snapshot, null_mut(), false);

    /*
     * Save additional parameters into the scandesc.  Everything else was set
     * up by RelationGetIndexScan.
     */
    (*scan).xs_snapshot = snapshot;
    (*scan).instrument = instrument;

    scan
}

/*
 * index_beginscan_internal --- common code for index_beginscan variants
 */
unsafe fn index_beginscan_internal(
    indexRelation: Relation,
    nkeys: c_int,
    norderbys: c_int,
    snapshot: Snapshot,
    pscan: ParallelIndexScanDesc,
    temp_snap: bool,
) -> IndexScanDesc {
    pg_func!(index_beginscan_internal);
    let scan: IndexScanDesc;

    RELATION_CHECKS!(indexRelation);
    CHECK_REL_PROCEDURE!(indexRelation, ambeginscan);

    if !(*(*indexRelation).rd_indam).ampredlocks {
        PredicateLockRelation(indexRelation, snapshot);
    }

    /*
     * We hold a reference count to the relcache entry throughout the scan.
     */
    RelationIncrementReferenceCount(indexRelation);

    /*
     * Tell the AM to open a scan.
     */
    scan = (*(*indexRelation).rd_indam).ambeginscan.unwrap_unchecked()(
        indexRelation,
        nkeys,
        norderbys,
    );
    /* Initialize information for parallel scan. */
    (*scan).parallel_scan = pscan;
    (*scan).xs_temp_snap = temp_snap;

    scan
}

/* ----------------
 *		index_rescan  - (re)start a scan of an index
 *
 * During a restart, the caller may specify a new set of scankeys and/or
 * orderbykeys; but the number of keys cannot differ from what index_beginscan
 * was told.  (Later we might relax that to "must not exceed", but currently
 * the index AMs tend to assume that scan->numberOfKeys is what to believe.)
 * To restart the scan without changing keys, pass NULL for the key arrays.
 * (Of course, keys *must* be passed on the first call, unless
 * scan->numberOfKeys is zero.)
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_rescan(
    scan: IndexScanDesc,
    keys: ScanKey,
    nkeys: c_int,
    orderbys: ScanKey,
    norderbys: c_int,
) {
    pg_func!(index_rescan);
    SCAN_CHECKS!(scan);
    CHECK_SCAN_PROCEDURE!(scan, amrescan);

    Assert!(nkeys == (*scan).numberOfKeys);
    Assert!(norderbys == (*scan).numberOfOrderBys);

    /* reset table AM state for rescan */
    if !(*scan).xs_heapfetch.is_null() {
        table_index_fetch_reset((*scan).xs_heapfetch);
    }

    (*scan).kill_prior_tuple = false; /* for safety */
    (*scan).xs_heap_continue = false;

    (*(*(*scan).indexRelation).rd_indam)
        .amrescan
        .unwrap_unchecked()(scan, keys, nkeys, orderbys, norderbys);
}

/* ----------------
 *		index_endscan - end a scan
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_endscan(scan: IndexScanDesc) {
    pg_func!(index_endscan);
    SCAN_CHECKS!(scan);
    CHECK_SCAN_PROCEDURE!(scan, amendscan);

    /* Release resources (like buffer pins) from table accesses */
    if !(*scan).xs_heapfetch.is_null() {
        table_index_fetch_end((*scan).xs_heapfetch);
        (*scan).xs_heapfetch = null_mut();
    }

    /* End the AM's scan */
    (*(*(*scan).indexRelation).rd_indam)
        .amendscan
        .unwrap_unchecked()(scan);

    /* Release index refcount acquired by index_beginscan */
    RelationDecrementReferenceCount((*scan).indexRelation);

    if (*scan).xs_temp_snap {
        UnregisterSnapshot((*scan).xs_snapshot);
    }

    /* Release the scan data structure itself */
    IndexScanEnd(scan);
}

/* ----------------
 *		index_markpos  - mark a scan position
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_markpos(scan: IndexScanDesc) {
    pg_func!(index_markpos);
    SCAN_CHECKS!(scan);
    CHECK_SCAN_PROCEDURE!(scan, ammarkpos);

    (*(*(*scan).indexRelation).rd_indam)
        .ammarkpos
        .unwrap_unchecked()(scan);
}

/* ----------------
 *		index_restrpos	- restore a scan position
 *
 * NOTE: this only restores the internal scan state of the index AM.  See
 * comments for ExecRestrPos().
 *
 * NOTE: For heap, in the presence of HOT chains, mark/restore only works
 * correctly if the scan's snapshot is MVCC-safe; that ensures that there's at
 * most one returnable tuple in each HOT chain, and so restoring the prior
 * state at the granularity of the index AM is sufficient.  Since the only
 * current user of mark/restore functionality is nodeMergejoin.c, this
 * effectively means that merge-join plans only work for MVCC snapshots.  This
 * could be fixed if necessary, but for now it seems unimportant.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_restrpos(scan: IndexScanDesc) {
    pg_func!(index_restrpos);
    Assert!(IsMVCCLikeSnapshot((*scan).xs_snapshot));

    SCAN_CHECKS!(scan);
    CHECK_SCAN_PROCEDURE!(scan, amrestrpos);

    /* reset table AM state for restoring the marked position */
    if !(*scan).xs_heapfetch.is_null() {
        table_index_fetch_reset((*scan).xs_heapfetch);
    }

    (*scan).kill_prior_tuple = false; /* for safety */
    (*scan).xs_heap_continue = false;

    (*(*(*scan).indexRelation).rd_indam)
        .amrestrpos
        .unwrap_unchecked()(scan);
}

/*
 * Estimates the shared memory needed for parallel scan, including any
 * AM-specific parallel scan state.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_parallelscan_estimate(
    indexRelation: Relation,
    nkeys: c_int,
    norderbys: c_int,
    snapshot: Snapshot,
) -> Size {
    pg_func!(index_parallelscan_estimate);
    let mut nbytes: Size;

    RELATION_CHECKS!(indexRelation);

    nbytes = offset_of!(ParallelIndexScanDescData, ps_snapshot_data);
    nbytes = add_size(nbytes, EstimateSnapshotSpace(snapshot));
    nbytes = MAXALIGN(nbytes);

    /*
     * If parallel scan index AM interface can't be used (or index AM provides
     * no such interface), assume there is no AM-specific data needed
     */
    if (*(*indexRelation).rd_indam)
        .amestimateparallelscan
        .is_some()
    {
        nbytes = add_size(
            nbytes,
            (*(*indexRelation).rd_indam)
                .amestimateparallelscan
                .unwrap_unchecked()(indexRelation, nkeys, norderbys),
        );
    }

    nbytes
}

/*
 * index_parallelscan_initialize - initialize parallel scan
 *
 * We initialize both the ParallelIndexScanDesc proper and the AM-specific
 * information which follows it.
 *
 * This function calls access method specific initialization routine to
 * initialize am specific information.  Call this just once in the leader
 * process; then, individual workers attach via index_beginscan_parallel.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_parallelscan_initialize(
    heapRelation: Relation,
    indexRelation: Relation,
    snapshot: Snapshot,
    target: ParallelIndexScanDesc,
) {
    pg_func!(index_parallelscan_initialize);
    let mut offset: Size;

    RELATION_CHECKS!(indexRelation);

    offset = add_size(
        offset_of!(ParallelIndexScanDescData, ps_snapshot_data),
        EstimateSnapshotSpace(snapshot),
    );
    offset = MAXALIGN(offset);

    (*target).ps_locator = (*heapRelation).rd_locator;
    (*target).ps_indexlocator = (*indexRelation).rd_locator;
    (*target).ps_offset_am = 0;
    SerializeSnapshot(
        snapshot,
        (&raw mut (*target).ps_snapshot_data).cast::<c_char>(),
    );

    /* aminitparallelscan is optional; assume no-op if not provided by AM */
    if (*(*indexRelation).rd_indam).aminitparallelscan.is_some() {
        let amtarget: *mut c_void;

        (*target).ps_offset_am = offset;
        amtarget = OffsetToPointer(target, (*target).ps_offset_am);
        (*(*indexRelation).rd_indam)
            .aminitparallelscan
            .unwrap_unchecked()(amtarget);
    }
}

/* ----------------
 *		index_parallelrescan  - (re)start a parallel scan of an index
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_parallelrescan(scan: IndexScanDesc) {
    SCAN_CHECKS!(scan);

    /* reset table AM state for rescan */
    if !(*scan).xs_heapfetch.is_null() {
        table_index_fetch_reset((*scan).xs_heapfetch);
    }

    /* amparallelrescan is optional; assume no-op if not provided by AM */
    if (*(*(*scan).indexRelation).rd_indam)
        .amparallelrescan
        .is_some()
    {
        (*(*(*scan).indexRelation).rd_indam)
            .amparallelrescan
            .unwrap_unchecked()(scan);
    }
}

/*
 * index_beginscan_parallel - join parallel index scan
 *
 * flags is a bitmask of ScanOptions affecting the underlying table scan. No
 * SO_INTERNAL_FLAGS are permitted.
 *
 * Caller must be holding suitable locks on the heap and the index.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_beginscan_parallel(
    heaprel: Relation,
    indexrel: Relation,
    instrument: *mut IndexScanInstrumentation,
    nkeys: c_int,
    norderbys: c_int,
    pscan: ParallelIndexScanDesc,
    flags: uint32,
) -> IndexScanDesc {
    let snapshot: Snapshot;
    let scan: IndexScanDesc;

    Assert!(RelFileLocatorEquals(
        (*heaprel).rd_locator,
        (*pscan).ps_locator
    ));
    Assert!(RelFileLocatorEquals(
        (*indexrel).rd_locator,
        (*pscan).ps_indexlocator
    ));

    snapshot = RestoreSnapshot((&raw mut (*pscan).ps_snapshot_data).cast::<c_char>());
    RegisterSnapshot(snapshot);
    scan = index_beginscan_internal(indexrel, nkeys, norderbys, snapshot, pscan, true);

    /*
     * Save additional parameters into the scandesc.  Everything else was set
     * up by index_beginscan_internal.
     */
    (*scan).heapRelation = heaprel;
    (*scan).xs_snapshot = snapshot;
    (*scan).instrument = instrument;

    /* prepare to fetch index matches from table */
    (*scan).xs_heapfetch = table_index_fetch_begin(heaprel, flags);

    scan
}

/* ----------------
 * index_getnext_tid - get the next TID from a scan
 *
 * The result is the next TID satisfying the scan keys,
 * or NULL if no more matching tuples exist.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_getnext_tid(
    scan: IndexScanDesc,
    direction: ScanDirection,
) -> ItemPointer {
    pg_func!(index_getnext_tid);
    let found: bool;

    SCAN_CHECKS!(scan);
    CHECK_SCAN_PROCEDURE!(scan, amgettuple);

    /* XXX: we should assert that a snapshot is pushed or registered */
    Assert!(TransactionIdIsValid(RecentXmin));

    /*
     * The AM's amgettuple proc finds the next index entry matching the scan
     * keys, and puts the TID into scan->xs_heaptid.  It should also set
     * scan->xs_recheck and possibly scan->xs_itup/scan->xs_hitup, though we
     * pay no attention to those fields here.
     */
    found = (*(*(*scan).indexRelation).rd_indam)
        .amgettuple
        .unwrap_unchecked()(scan, direction);

    /* Reset kill flag immediately for safety */
    (*scan).kill_prior_tuple = false;
    (*scan).xs_heap_continue = false;

    /* If we're out of index entries, we're done */
    if !found {
        /* reset table AM state */
        if !(*scan).xs_heapfetch.is_null() {
            table_index_fetch_reset((*scan).xs_heapfetch);
        }

        return null_mut();
    }
    Assert!(ItemPointerIsValid(&raw const (*scan).xs_heaptid));

    pgstat_count_index_tuples((*scan).indexRelation, 1);

    /* Return the TID of the tuple we found. */
    &raw mut (*scan).xs_heaptid
}

/* ----------------
 *		index_fetch_heap - get the scan's next heap tuple
 *
 * The result is a visible heap tuple associated with the index TID most
 * recently fetched by index_getnext_tid, or NULL if no more matching tuples
 * exist.  (There can be more than one matching tuple because of HOT chains,
 * although when using an MVCC snapshot it should be impossible for more than
 * one such tuple to exist.)
 *
 * On success, the buffer containing the heap tup is pinned (the pin will be
 * dropped in a future index_getnext_tid, index_fetch_heap or index_endscan
 * call).
 *
 * Note: caller must check scan->xs_recheck, and perform rechecking of the
 * scan keys if required.  We do not do that here because we don't have
 * enough information to do it efficiently in the general case.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_fetch_heap(scan: IndexScanDesc, slot: *mut TupleTableSlot) -> bool {
    let mut all_dead: bool = false;
    let found: bool;

    found = table_index_fetch_tuple(
        (*scan).xs_heapfetch,
        &raw mut (*scan).xs_heaptid,
        (*scan).xs_snapshot,
        slot,
        &raw mut (*scan).xs_heap_continue,
        &raw mut all_dead,
    );

    if found {
        pgstat_count_heap_fetch((*scan).indexRelation);
    }

    /*
     * If we scanned a whole HOT chain and found only dead tuples, tell index
     * AM to kill its entry for that TID (this will take effect in the next
     * amgettuple call, in index_getnext_tid).  We do not do this when in
     * recovery because it may violate MVCC to do so.  See comments in
     * RelationGetIndexScan().
     */
    if !(*scan).xactStartedInRecovery {
        (*scan).kill_prior_tuple = all_dead;
    }

    found
}

/* ----------------
 *		index_getnext_slot - get the next tuple from a scan
 *
 * The result is true if a tuple satisfying the scan keys and the snapshot was
 * found, false otherwise.  The tuple is stored in the specified slot.
 *
 * On success, resources (like buffer pins) are likely to be held, and will be
 * dropped by a future index_getnext_tid, index_fetch_heap or index_endscan
 * call).
 *
 * Note: caller must check scan->xs_recheck, and perform rechecking of the
 * scan keys if required.  We do not do that here because we don't have
 * enough information to do it efficiently in the general case.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_getnext_slot(
    scan: IndexScanDesc,
    direction: ScanDirection,
    slot: *mut TupleTableSlot,
) -> bool {
    loop {
        if !(*scan).xs_heap_continue {
            let tid: ItemPointer;

            /* Time to fetch the next TID from the index */
            tid = index_getnext_tid(scan, direction);

            /* If we're out of index entries, we're done */
            if tid.is_null() {
                break;
            }

            Assert!(ItemPointerEquals(tid, &raw mut (*scan).xs_heaptid));
        }

        /*
         * Fetch the next (or only) visible heap tuple for this index entry.
         * If we don't find anything, loop around and grab the next TID from
         * the index.
         */
        Assert!(ItemPointerIsValid(&raw const (*scan).xs_heaptid));
        if index_fetch_heap(scan, slot) {
            return true;
        }
    }

    false
}

/* ----------------
 *		index_getbitmap - get all tuples at once from an index scan
 *
 * Adds the TIDs of all heap tuples satisfying the scan keys to a bitmap.
 * Since there's no interlock between the index scan and the eventual heap
 * access, this is only safe to use with MVCC-based snapshots: the heap
 * item slot could have been replaced by a newer tuple by the time we get
 * to it.
 *
 * Returns the number of matching tuples found.  (Note: this might be only
 * approximate, so it should only be used for statistical purposes.)
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_getbitmap(scan: IndexScanDesc, bitmap: *mut TIDBitmap) -> int64 {
    pg_func!(index_getbitmap);
    let ntids: int64;

    SCAN_CHECKS!(scan);
    CHECK_SCAN_PROCEDURE!(scan, amgetbitmap);

    /* just make sure this is false... */
    (*scan).kill_prior_tuple = false;

    /*
     * have the am's getbitmap proc do all the work.
     */
    ntids = (*(*(*scan).indexRelation).rd_indam)
        .amgetbitmap
        .unwrap_unchecked()(scan, bitmap);

    pgstat_count_index_tuples((*scan).indexRelation, ntids);

    ntids
}

/* ----------------
 *		index_bulk_delete - do mass deletion of index entries
 *
 *		callback routine tells whether a given main-heap tuple is
 *		to be deleted
 *
 *		return value is an optional palloc'd struct of statistics
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_bulk_delete(
    info: *mut IndexVacuumInfo,
    istat: *mut IndexBulkDeleteResult,
    callback: IndexBulkDeleteCallback,
    callback_state: *mut c_void,
) -> *mut IndexBulkDeleteResult {
    pg_func!(index_bulk_delete);
    let indexRelation: Relation = (*info).index;

    RELATION_CHECKS!(indexRelation);
    CHECK_REL_PROCEDURE!(indexRelation, ambulkdelete);

    (*(*indexRelation).rd_indam).ambulkdelete.unwrap_unchecked()(
        info,
        istat,
        callback,
        callback_state,
    )
}

/* ----------------
 *		index_vacuum_cleanup - do post-deletion cleanup of an index
 *
 *		return value is an optional palloc'd struct of statistics
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_vacuum_cleanup(
    info: *mut IndexVacuumInfo,
    istat: *mut IndexBulkDeleteResult,
) -> *mut IndexBulkDeleteResult {
    pg_func!(index_vacuum_cleanup);
    let indexRelation: Relation = (*info).index;

    RELATION_CHECKS!(indexRelation);
    CHECK_REL_PROCEDURE!(indexRelation, amvacuumcleanup);

    (*(*indexRelation).rd_indam)
        .amvacuumcleanup
        .unwrap_unchecked()(info, istat)
}

/* ----------------
 *		index_can_return
 *
 *		Does the index access method support index-only scans for the given
 *		column?
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_can_return(indexRelation: Relation, attno: c_int) -> bool {
    pg_func!(index_can_return);
    RELATION_CHECKS!(indexRelation);

    /* amcanreturn is optional; assume false if not provided by AM */
    if (*(*indexRelation).rd_indam).amcanreturn.is_none() {
        return false;
    }

    (*(*indexRelation).rd_indam).amcanreturn.unwrap_unchecked()(indexRelation, attno)
}

/* ----------------
 *		index_getprocid
 *
 *		Index access methods typically require support routines that are
 *		not directly the implementation of any WHERE-clause query operator
 *		and so cannot be kept in pg_amop.  Instead, such routines are kept
 *		in pg_amproc.  These registered procedure OIDs are assigned numbers
 *		according to a convention established by the access method.
 *		The general index code doesn't know anything about the routines
 *		involved; it just builds an ordered list of them for
 *		each attribute on which an index is defined.
 *
 *		As of Postgres 8.3, support routines within an operator family
 *		are further subdivided by the "left type" and "right type" of the
 *		query operator(s) that they support.  The "default" functions for a
 *		particular indexed attribute are those with both types equal to
 *		the index opclass' opcintype (note that this is subtly different
 *		from the indexed attribute's own type: it may be a binary-compatible
 *		type instead).  Only the default functions are stored in relcache
 *		entries --- access methods can use the syscache to look up non-default
 *		functions.
 *
 *		This routine returns the requested default procedure OID for a
 *		particular indexed attribute.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_getprocid(
    irel: Relation,
    attnum: AttrNumber,
    procnum: uint16,
) -> RegProcedure {
    let loc: *mut RegProcedure;
    let nproc: c_int;
    let procindex: c_int;

    nproc = (*(*irel).rd_indam).amsupport as c_int;

    Assert!(procnum > 0 && procnum <= nproc as uint16);

    /* attnum and procnum are promoted to int; the int arithmetic wraps */
    procindex = nproc
        .wrapping_mul(attnum as c_int - 1)
        .wrapping_add(procnum as c_int - 1);

    loc = (*irel).rd_support;

    Assert!(!loc.is_null());

    *loc.offset(procindex as isize)
}

/* ----------------
 *		index_getprocinfo
 *
 *		This routine allows index AMs to keep fmgr lookup info for
 *		support procs in the relcache.  As above, only the "default"
 *		functions for any particular indexed attribute are cached.
 *
 * Note: the return value points into cached data that will be lost during
 * any relcache rebuild!  Therefore, either use the callinfo right away,
 * or save it only after having acquired some type of lock on the index rel.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_getprocinfo(
    irel: Relation,
    attnum: AttrNumber,
    procnum: uint16,
) -> *mut FmgrInfo {
    pg_func!(index_getprocinfo);
    let mut locinfo: *mut FmgrInfo;
    let nproc: c_int;
    let optsproc: c_int;
    let procindex: c_int;

    nproc = (*(*irel).rd_indam).amsupport as c_int;
    optsproc = (*(*irel).rd_indam).amoptsprocnum as c_int;

    Assert!(procnum > 0 && procnum <= nproc as uint16);

    /* attnum and procnum are promoted to int; the int arithmetic wraps */
    procindex = nproc
        .wrapping_mul(attnum as c_int - 1)
        .wrapping_add(procnum as c_int - 1);

    locinfo = (*irel).rd_supportinfo;

    Assert!(!locinfo.is_null());

    locinfo = locinfo.offset(procindex as isize);

    /* Initialize the lookup info if first time through */
    if (*locinfo).fn_oid == InvalidOid {
        let loc: *mut RegProcedure = (*irel).rd_support;
        let procId: RegProcedure;

        Assert!(!loc.is_null());

        procId = *loc.offset(procindex as isize);

        /*
         * Complain if function was not found during IndexSupportInitialize.
         * This should not happen unless the system tables contain bogus
         * entries for the index opclass.  (If an AM wants to allow a support
         * function to be optional, it can use index_getprocid.)
         */
        if !RegProcedureIsValid(procId) {
            elog!(
                ERROR,
                "missing support function %d for attribute %d of index \"%s\"",
                procnum as c_int,
                attnum as c_int,
                RelationGetRelationName(irel)
            );
        }

        fmgr_info_cxt(procId, locinfo, (*irel).rd_indexcxt);

        if procnum as c_int != optsproc {
            /* Initialize locinfo->fn_expr with opclass options Const */
            let attoptions: *mut *mut bytea = RelationGetIndexAttOptions(irel, false);
            let oldcxt: MemoryContext = MemoryContextSwitchTo((*irel).rd_indexcxt);

            set_fn_opclass_options(locinfo, *attoptions.offset((attnum as c_int - 1) as isize));

            MemoryContextSwitchTo(oldcxt);
        }
    }

    locinfo
}

/* ----------------
 *		index_store_float8_orderby_distances
 *
 *		Convert AM distance function's results (that can be inexact)
 *		to ORDER BY types and save them into xs_orderbyvals/xs_orderbynulls
 *		for a possible recheck.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_store_float8_orderby_distances(
    scan: IndexScanDesc,
    orderByTypes: *mut Oid,
    distances: *mut IndexOrderByDistance,
    recheckOrderBy: bool,
) {
    pg_func!(index_store_float8_orderby_distances);
    let mut i: c_int;

    Assert!(!distances.is_null() || !recheckOrderBy);

    (*scan).xs_recheckorderby = recheckOrderBy;

    i = 0;
    while i < (*scan).numberOfOrderBys {
        if *orderByTypes.offset(i as isize) == FLOAT8OID as Oid {
            if !distances.is_null() && !(*distances.offset(i as isize)).isnull {
                *(*scan).xs_orderbyvals.offset(i as isize) =
                    Float8GetDatum((*distances.offset(i as isize)).value);
                *(*scan).xs_orderbynulls.offset(i as isize) = false;
            } else {
                *(*scan).xs_orderbyvals.offset(i as isize) = 0 as Datum;
                *(*scan).xs_orderbynulls.offset(i as isize) = true;
            }
        } else if *orderByTypes.offset(i as isize) == FLOAT4OID as Oid {
            /* convert distance function's result to ORDER BY type */
            if !distances.is_null() && !(*distances.offset(i as isize)).isnull {
                *(*scan).xs_orderbyvals.offset(i as isize) =
                    Float4GetDatum((*distances.offset(i as isize)).value as float4);
                *(*scan).xs_orderbynulls.offset(i as isize) = false;
            } else {
                *(*scan).xs_orderbyvals.offset(i as isize) = 0 as Datum;
                *(*scan).xs_orderbynulls.offset(i as isize) = true;
            }
        } else {
            /*
             * If the ordering operator's return value is anything else, we
             * don't know how to convert the float8 bound calculated by the
             * distance function to that.  The executor won't actually need
             * the order by values we return here, if there are no lossy
             * results, so only insist on converting if the *recheck flag is
             * set.
             */
            if (*scan).xs_recheckorderby {
                elog!(
                    ERROR,
                    "ORDER BY operator must return float8 or float4 if the distance function is lossy"
                );
            }
            *(*scan).xs_orderbynulls.offset(i as isize) = true;
        }
        i += 1;
    }
}

/* ----------------
 *      index_opclass_options
 *
 *      Parse opclass-specific options for index column.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_opclass_options(
    indrel: Relation,
    attnum: AttrNumber,
    attoptions: Datum,
    validate: bool,
) -> *mut bytea {
    pg_func!(index_opclass_options);
    let amoptsprocnum: c_int = (*(*indrel).rd_indam).amoptsprocnum as c_int;
    let mut procid: Oid = InvalidOid;
    let procinfo: *mut FmgrInfo;
    let mut relopts = MaybeUninit::<local_relopts>::uninit();

    /* fetch options support procedure if specified */
    if amoptsprocnum != 0 {
        procid = index_getprocid(indrel, attnum, amoptsprocnum as uint16);
    }

    if !OidIsValid(procid) {
        let opclass: Oid;
        let indclassDatum: Datum;
        let indclass: *mut oidvector;

        if DatumGetPointer(attoptions).is_null() {
            return null_mut(); /* ok, no options, no procedure */
        }

        /*
         * Report an error if the opclass's options-parsing procedure does not
         * exist but the opclass options are specified.
         */
        indclassDatum = SysCacheGetAttrNotNull(
            INDEXRELID,
            (*indrel).rd_indextuple,
            Anum_pg_index_indclass as AttrNumber,
        );
        indclass = DatumGetPointer(indclassDatum) as *mut oidvector;
        opclass = *(&raw const (*indclass).values)
            .cast::<Oid>()
            .offset((attnum as c_int - 1) as isize);

        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "operator class %s has no options",
                generate_opclass_name(opclass)
            )
        );
    }

    init_local_reloptions(relopts.as_mut_ptr(), 0);

    procinfo = index_getprocinfo(indrel, attnum, amoptsprocnum as uint16);

    let _ = FunctionCall1(procinfo, PointerGetDatum(relopts.as_mut_ptr()));

    build_local_reloptions(relopts.as_mut_ptr(), attoptions, validate) as *mut bytea
}
