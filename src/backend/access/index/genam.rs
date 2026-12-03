/*-------------------------------------------------------------------------
 *
 * genam.rs
 *	  general index access method routines
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/index/genam.rs
 *
 * NOTES
 *	  many of the old access method routines have been turned into
 *	  macros and moved to genam.h -cim 4/30/91
 *
 * Ported from genam.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of, transmute};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(RelationGetIndexScan(_, _, _));
pg_check_decl!(IndexScanEnd(_));
pg_check_decl!(BuildIndexValueDescription(_, _, _));
pg_check_decl!(index_compute_xid_horizon_for_tuples(_, _, _, _, _));
pg_check_decl!(systable_beginscan(_, _, _, _, _, _));
pg_check_decl!(systable_getnext(_));
pg_check_decl!(systable_recheck_tuple(_, _));
pg_check_decl!(systable_endscan(_));
pg_check_decl!(systable_beginscan_ordered(_, _, _, _, _));
pg_check_decl!(systable_getnext_ordered(_, _));
pg_check_decl!(systable_endscan_ordered(_));
pg_check_decl!(systable_inplace_update_begin(_, _, _, _, _, _, _, _));
pg_check_decl!(systable_inplace_update_finish(_, _));
pg_check_decl!(systable_inplace_update_cancel(_));

/* ----------------------------------------------------------------
 *		general access method routines
 *
 *		All indexed access methods use an identical scan structure.
 *		We don't know how the various AMs do locking, however, so we don't
 *		do anything about that here.
 *
 *		The intent is that an AM implementor will define a beginscan routine
 *		that calls RelationGetIndexScan, to fill in the scan, and then does
 *		whatever kind of locking he wants.
 *
 *		At the end of a scan, the AM's endscan routine undoes the locking,
 *		but does *not* call IndexScanEnd --- the higher-level index_endscan
 *		routine does that.  (We can't do it in the AM because index_endscan
 *		still needs to touch the IndexScanDesc after calling the AM.)
 *
 *		Because of this, the AM does not have a choice whether to call
 *		RelationGetIndexScan or not; its beginscan routine must return an
 *		object made by RelationGetIndexScan.  This is kinda ugly but not
 *		worth cleaning up now.
 * ----------------------------------------------------------------
 */

/* ----------------
 *	RelationGetIndexScan -- Create and fill an IndexScanDesc.
 *
 *		This routine creates an index scan structure and sets up initial
 *		contents for it.
 *
 *		Parameters:
 *				indexRelation -- index relation for scan.
 *				nkeys -- count of scan keys (index qual conditions).
 *				norderbys -- count of index order-by operators.
 *
 *		Returns:
 *				An initialized IndexScanDesc.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationGetIndexScan(
    indexRelation: Relation,
    nkeys: c_int,
    norderbys: c_int,
) -> IndexScanDesc {
    let scan: IndexScanDesc;

    scan = palloc_object::<IndexScanDescData>();

    (*scan).heapRelation = null_mut(); /* may be set later */
    (*scan).xs_heapfetch = null_mut();
    (*scan).indexRelation = indexRelation;
    (*scan).xs_snapshot = InvalidSnapshot; /* caller must initialize this */
    (*scan).numberOfKeys = nkeys;
    (*scan).numberOfOrderBys = norderbys;

    /*
     * We allocate key workspace here, but it won't get filled until amrescan.
     */
    if nkeys > 0 {
        (*scan).keyData = palloc_array::<ScanKeyData>(nkeys as Size);
    } else {
        (*scan).keyData = null_mut();
    }
    if norderbys > 0 {
        (*scan).orderByData = palloc_array::<ScanKeyData>(norderbys as Size);
    } else {
        (*scan).orderByData = null_mut();
    }

    (*scan).xs_want_itup = false; /* may be set later */

    /*
     * During recovery we ignore killed tuples and don't bother to kill them
     * either. We do this because the xmin on the primary node could easily be
     * later than the xmin on the standby node, so that what the primary
     * thinks is killed is supposed to be visible on standby. So for correct
     * MVCC for queries during recovery we must ignore these hints and check
     * all tuples. Do *not* set ignore_killed_tuples to true when running in a
     * transaction that was started during recovery. xactStartedInRecovery
     * should not be altered by index AMs.
     */
    (*scan).kill_prior_tuple = false;
    (*scan).xactStartedInRecovery = TransactionStartedDuringRecovery();
    (*scan).ignore_killed_tuples = !(*scan).xactStartedInRecovery;

    (*scan).opaque = null_mut();
    (*scan).instrument = null_mut();

    (*scan).xs_itup = null_mut();
    (*scan).xs_itupdesc = null_mut();
    (*scan).xs_hitup = null_mut();
    (*scan).xs_hitupdesc = null_mut();

    scan
}

/* ----------------
 *	IndexScanEnd -- End an index scan.
 *
 *		This routine just releases the storage acquired by
 *		RelationGetIndexScan().  Any AM-level resources are
 *		assumed to already have been released by the AM's
 *		endscan routine.
 *
 *	Returns:
 *		None.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IndexScanEnd(scan: IndexScanDesc) {
    if !(*scan).keyData.is_null() {
        pfree((*scan).keyData as *mut c_void);
    }
    if !(*scan).orderByData.is_null() {
        pfree((*scan).orderByData as *mut c_void);
    }

    pfree(scan as *mut c_void);
}

/*
 * BuildIndexValueDescription
 *
 * Construct a string describing the contents of an index entry, in the
 * form "(key_name, ...)=(key_value, ...)".  This is currently used
 * for building unique-constraint, exclusion-constraint error messages, and
 * logical replication conflict error messages so only key columns of the index
 * are checked and printed.
 *
 * Note that if the user does not have permissions to view all of the
 * columns involved then a NULL is returned.  Returning a partial key seems
 * unlikely to be useful and we have no way to know which of the columns the
 * user provided (unlike in ExecBuildSlotValueDescription).
 *
 * The passed-in values/nulls arrays are the "raw" input to the index AM,
 * e.g. results of FormIndexDatum --- this is not necessarily what is stored
 * in the index, but it's what the user perceives to be stored.
 *
 * Note: if you change anything here, check whether
 * ExecBuildSlotPartitionKeyDescription() in execMain.c needs a similar
 * change.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BuildIndexValueDescription(
    indexRelation: Relation,
    values: *const Datum,
    isnull: *const bool,
) -> *mut c_char {
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let idxrec: Form_pg_index;
    let indnkeyatts: c_int;
    let mut i: c_int;
    let mut keyno: c_int;
    let indexrelid: Oid = RelationGetRelid(indexRelation);
    let indrelid: Oid;
    let aclresult: AclResult;

    indnkeyatts = IndexRelationGetNumberOfKeyAttributes(indexRelation) as c_int;

    /*
     * Check permissions- if the user does not have access to view all of the
     * key columns then return NULL to avoid leaking data.
     *
     * First check if RLS is enabled for the relation.  If so, return NULL to
     * avoid leaking data.
     *
     * Next we need to check table-level SELECT access and then, if there is
     * no access there, check column-level permissions.
     */
    idxrec = (*indexRelation).rd_index;
    indrelid = (*idxrec).indrelid;
    Assert!(indexrelid == (*idxrec).indexrelid);

    /* RLS check- if RLS is enabled then we don't return anything. */
    if check_enable_rls(indrelid, InvalidOid, true) == RLS_ENABLED as c_int {
        return null_mut();
    }

    /* Table-level SELECT is enough, if the user has it */
    aclresult = pg_class_aclcheck(indrelid, GetUserId(), ACL_SELECT as AclMode);
    if aclresult != ACLCHECK_OK {
        /*
         * No table-level access, so step through the columns in the index and
         * make sure the user has SELECT rights on all of them.
         */
        keyno = 0;
        while keyno < indnkeyatts {
            let attnum: AttrNumber = *(&raw const (*idxrec).indkey.values)
                .cast::<int16>()
                .offset(keyno as isize);

            /*
             * Note that if attnum == InvalidAttrNumber, then this is an index
             * based on an expression and we return no detail rather than try
             * to figure out what column(s) the expression includes and if the
             * user has SELECT rights on them.
             */
            if attnum as c_int == InvalidAttrNumber
                || pg_attribute_aclcheck(indrelid, attnum, GetUserId(), ACL_SELECT as AclMode)
                    != ACLCHECK_OK
            {
                /* No access, so clean up and return */
                return null_mut();
            }
            keyno += 1;
        }
    }

    initStringInfo(buf.as_mut_ptr());
    appendStringInfo!(
        buf.as_mut_ptr(),
        "(%s)=(",
        pg_get_indexdef_columns(indexrelid, true)
    );

    i = 0;
    while i < indnkeyatts {
        let val: *mut c_char;

        if *isnull.offset(i as isize) {
            val = c"null".as_ptr() as *mut c_char;
        } else {
            let mut foutoid: Oid = InvalidOid;
            let mut typisvarlena: bool = false;

            /*
             * The provided data is not necessarily of the type stored in the
             * index; rather it is of the index opclass's input type. So look
             * at rd_opcintype not the index tupdesc.
             *
             * Note: this is a bit shaky for opclasses that have pseudotype
             * input types such as ANYARRAY or RECORD.  Currently, the
             * typoutput functions associated with the pseudotypes will work
             * okay, but we might have to try harder in future.
             */
            getTypeOutputInfo(
                *(*indexRelation).rd_opcintype.offset(i as isize),
                &raw mut foutoid,
                &raw mut typisvarlena,
            );
            val = OidOutputFunctionCall(foutoid, *values.offset(i as isize));
        }

        if i > 0 {
            appendStringInfoString(buf.as_mut_ptr(), c", ".as_ptr());
        }
        appendStringInfoString(buf.as_mut_ptr(), val);
        i += 1;
    }

    appendStringInfoChar(buf.as_mut_ptr(), b')' as c_char);

    (*buf.as_ptr()).data
}

/*
 * Get the snapshotConflictHorizon from the table entries pointed to by the
 * index tuples being deleted using an AM-generic approach.
 *
 * This is a table_index_delete_tuples() shim used by index AMs that only need
 * to consult the tableam to get a snapshotConflictHorizon value, and only
 * expect to delete index tuples that are already known deletable (typically
 * due to having LP_DEAD bits set).  When a snapshotConflictHorizon value
 * isn't needed in index AM's deletion WAL record, it is safe for it to skip
 * calling here entirely.
 *
 * We assume that caller index AM uses the standard IndexTuple representation,
 * with table TIDs stored in the t_tid field.  We also expect (and assert)
 * that the line pointers on page for 'itemnos' offsets are already marked
 * LP_DEAD.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_compute_xid_horizon_for_tuples(
    irel: Relation,
    hrel: Relation,
    ibuf: Buffer,
    itemnos: *mut OffsetNumber,
    nitems: c_int,
) -> TransactionId {
    /* uninitialized in the C */
    let mut delstate: TM_IndexDeleteOp = core::mem::zeroed();
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut snapshotConflictHorizon: TransactionId = InvalidTransactionId;
    let ipage: Page = BufferGetPage(ibuf);
    let mut itup: IndexTuple;

    Assert!(nitems > 0);

    delstate.irel = irel;
    delstate.iblknum = BufferGetBlockNumber(ibuf);
    delstate.bottomup = false;
    delstate.bottomupfreespace = 0;
    delstate.ndeltids = 0;
    delstate.deltids = palloc_array::<TM_IndexDelete>(nitems as Size);
    delstate.status = palloc_array::<TM_IndexStatus>(nitems as Size);

    /* identify what the index tuples about to be deleted point to */
    let mut i: c_int = 0;
    while i < nitems {
        let offnum: OffsetNumber = *itemnos.offset(i as isize);
        let iitemid: ItemId;

        iitemid = PageGetItemId(ipage, offnum);
        itup = PageGetItem(ipage, iitemid) as IndexTuple;

        Assert!(ItemIdIsDead(iitemid));

        ItemPointerCopy(
            &raw const (*itup).t_tid,
            &raw mut (*delstate.deltids.offset(i as isize)).tid,
        );
        /* int stored into the int16 id, truncating as the C's assignment */
        (*delstate.deltids.offset(i as isize)).id = delstate.ndeltids as int16;
        (*delstate.status.offset(i as isize)).idxoffnum = offnum;
        (*delstate.status.offset(i as isize)).knowndeletable = true; /* LP_DEAD-marked */
        (*delstate.status.offset(i as isize)).promising = false; /* unused */
        (*delstate.status.offset(i as isize)).freespace = 0; /* unused */

        /* bounded by nitems, an int */
        delstate.ndeltids += 1;
        i += 1;
    }

    /* determine the actual xid horizon */
    snapshotConflictHorizon = table_index_delete_tuples(hrel, &raw mut delstate);

    /* assert tableam agrees that all items are deletable */
    Assert!(delstate.ndeltids == nitems);

    pfree(delstate.deltids as *mut c_void);
    pfree(delstate.status as *mut c_void);

    snapshotConflictHorizon
}

/* ----------------------------------------------------------------
 *		heap-or-index-scan access to system catalogs
 *
 *		These functions support system catalog accesses that normally use
 *		an index but need to be capable of being switched to heap scans
 *		if the system indexes are unavailable.
 *
 *		The specified scan keys must be compatible with the named index.
 *		Generally this means that they must constrain either all columns
 *		of the index, or the first K columns of an N-column index.
 *
 *		These routines could work with non-system tables, actually,
 *		but they're only useful when there is a known index to use with
 *		the given scan keys; so in practice they're only good for
 *		predetermined types of scans of system catalogs.
 * ----------------------------------------------------------------
 */

/*
 * systable_beginscan --- set up for heap-or-index scan
 *
 *	rel: catalog to scan, already opened and suitably locked
 *	indexId: OID of index to conditionally use
 *	indexOK: if false, forces a heap scan (see notes below)
 *	snapshot: time qual to use (NULL for a recent catalog snapshot)
 *	nkeys, key: scan keys
 *
 * The attribute numbers in the scan key should be set for the heap case.
 * If we choose to index, we convert them to 1..n to reference the index
 * columns.  Note this means there must be one scankey qualification per
 * index column!  This is checked by the Asserts in the normal, index-using
 * case, but won't be checked if the heapscan path is taken.
 *
 * The routine checks the normal cases for whether an indexscan is safe,
 * but caller can make additional checks and pass indexOK=false if needed.
 * In standard case indexOK can simply be constant TRUE.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn systable_beginscan(
    heapRelation: Relation,
    indexId: Oid,
    indexOK: bool,
    mut snapshot: Snapshot,
    nkeys: c_int,
    key: ScanKey,
) -> SysScanDesc {
    pg_func!(systable_beginscan);
    let sysscan: SysScanDesc;
    let irel: Relation;

    if indexOK && !IgnoreSystemIndexes && !ReindexIsProcessingIndex(indexId) {
        irel = index_open(indexId, AccessShareLock as LOCKMODE);
    } else {
        irel = null_mut();
    }

    sysscan = palloc_object::<SysScanDescData>();

    (*sysscan).heap_rel = heapRelation;
    (*sysscan).irel = irel;
    (*sysscan).slot = table_slot_create(heapRelation, null_mut());

    if snapshot.is_null() {
        let relid: Oid = RelationGetRelid(heapRelation);

        snapshot = RegisterSnapshot(GetCatalogSnapshot(relid));
        (*sysscan).snapshot = snapshot;
    } else {
        /* Caller is responsible for any snapshot. */
        (*sysscan).snapshot = null_mut();
    }

    /*
     * If CheckXidAlive is set then set a flag to indicate that system table
     * scan is in-progress.  See detailed comments in xact.c where these
     * variables are declared.
     */
    if TransactionIdIsValid(CheckXidAlive) {
        bsysscan = true;
    }

    if !irel.is_null() {
        let mut i: c_int;
        let idxkey: ScanKey;

        idxkey = palloc_array::<ScanKeyData>(nkeys as Size);

        /* Convert attribute numbers to be index column numbers. */
        i = 0;
        while i < nkeys {
            let mut j: c_int;

            memcpy(
                idxkey.offset(i as isize) as *mut c_void,
                key.offset(i as isize) as *const c_void,
                size_of::<ScanKeyData>(),
            );

            j = 0;
            while j < IndexRelationGetNumberOfAttributes(irel) as c_int {
                if (*key.offset(i as isize)).sk_attno
                    == *(&raw const (*(*irel).rd_index).indkey.values)
                        .cast::<int16>()
                        .offset(j as isize)
                {
                    /* j is below indnatts, an int16: the int fits AttrNumber */
                    (*idxkey.offset(i as isize)).sk_attno = (j + 1) as AttrNumber;
                    break;
                }
                j += 1;
            }
            if j == IndexRelationGetNumberOfAttributes(irel) as c_int {
                elog!(ERROR, "column is not in index");
            }
            i += 1;
        }

        (*sysscan).iscan = index_beginscan(
            heapRelation,
            irel,
            snapshot,
            null_mut(),
            nkeys,
            0,
            SO_NONE as uint32,
        );
        index_rescan((*sysscan).iscan, idxkey, nkeys, null_mut(), 0);
        (*sysscan).scan = null_mut();

        pfree(idxkey as *mut c_void);
    } else {
        /*
         * We disallow synchronized scans when forced to use a heapscan on a
         * catalog.  In most cases the desired rows are near the front, so
         * that the unpredictable start point of a syncscan is a serious
         * disadvantage; and there are no compensating advantages, because
         * it's unlikely that such scans will occur in parallel.
         */
        (*sysscan).scan = table_beginscan_strat(heapRelation, snapshot, nkeys, key, true, false);
        (*sysscan).iscan = null_mut();
    }

    sysscan
}

/*
 * HandleConcurrentAbort - Handle concurrent abort of the CheckXidAlive.
 *
 * Error out, if CheckXidAlive is aborted. We can't directly use
 * TransactionIdDidAbort as after crash such transaction might not have been
 * marked as aborted.  See detailed comments in xact.c where the variable
 * is declared.
 */
#[inline(always)]
unsafe fn HandleConcurrentAbort() {
    pg_func!(HandleConcurrentAbort);
    if TransactionIdIsValid(CheckXidAlive)
        && !TransactionIdIsInProgress(CheckXidAlive)
        && !TransactionIdDidCommit(CheckXidAlive)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_TRANSACTION_ROLLBACK),
            errmsg!("transaction aborted during system catalog scan")
        );
    }
}

/*
 * systable_getnext --- get next tuple in a heap-or-index scan
 *
 * Returns NULL if no more tuples available.
 *
 * Note that returned tuple is a reference to data in a disk buffer;
 * it must not be modified, and should be presumed inaccessible after
 * next getnext() or endscan() call.
 *
 * XXX: It'd probably make sense to offer a slot based interface, at least
 * optionally.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn systable_getnext(sysscan: SysScanDesc) -> HeapTuple {
    pg_func!(systable_getnext);
    let mut htup: HeapTuple = null_mut();

    if !(*sysscan).irel.is_null() {
        if index_getnext_slot((*sysscan).iscan, ForwardScanDirection, (*sysscan).slot) {
            let mut shouldFree: bool = false;

            htup = ExecFetchSlotHeapTuple((*sysscan).slot, false, &raw mut shouldFree);
            Assert!(!shouldFree);

            /*
             * We currently don't need to support lossy index operators for
             * any system catalog scan.  It could be done here, using the scan
             * keys to drive the operator calls, if we arranged to save the
             * heap attnums during systable_beginscan(); this is practical
             * because we still wouldn't need to support indexes on
             * expressions.
             */
            if (*(*sysscan).iscan).xs_recheck {
                elog!(
                    ERROR,
                    "system catalog scans with lossy index conditions are not implemented"
                );
            }
        }
    } else {
        if table_scan_getnextslot((*sysscan).scan, ForwardScanDirection, (*sysscan).slot) {
            let mut shouldFree: bool = false;

            htup = ExecFetchSlotHeapTuple((*sysscan).slot, false, &raw mut shouldFree);
            Assert!(!shouldFree);
        }
    }

    /*
     * Handle the concurrent abort while fetching the catalog tuple during
     * logical streaming of a transaction.
     */
    HandleConcurrentAbort();

    htup
}

/*
 * systable_recheck_tuple --- recheck visibility of most-recently-fetched tuple
 *
 * In particular, determine if this tuple would be visible to a catalog scan
 * that started now.  We don't handle the case of a non-MVCC scan snapshot,
 * because no caller needs that yet.
 *
 * This is useful to test whether an object was deleted while we waited to
 * acquire lock on it.
 *
 * Note: we don't actually *need* the tuple to be passed in, but it's a
 * good crosscheck that the caller is interested in the right tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn systable_recheck_tuple(sysscan: SysScanDesc, tup: HeapTuple) -> bool {
    let mut freshsnap: Snapshot;
    let result: bool;

    Assert!(tup == ExecFetchSlotHeapTuple((*sysscan).slot, false, null_mut()));

    freshsnap = GetCatalogSnapshot(RelationGetRelid((*sysscan).heap_rel));
    freshsnap = RegisterSnapshot(freshsnap);

    result = table_tuple_satisfies_snapshot((*sysscan).heap_rel, (*sysscan).slot, freshsnap);
    UnregisterSnapshot(freshsnap);

    /*
     * Handle the concurrent abort while fetching the catalog tuple during
     * logical streaming of a transaction.
     */
    HandleConcurrentAbort();

    result
}

/*
 * systable_endscan --- close scan, release resources
 *
 * Note that it's still up to the caller to close the heap relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn systable_endscan(sysscan: SysScanDesc) {
    if !(*sysscan).slot.is_null() {
        ExecDropSingleTupleTableSlot((*sysscan).slot);
        (*sysscan).slot = null_mut();
    }

    if !(*sysscan).irel.is_null() {
        index_endscan((*sysscan).iscan);
        index_close((*sysscan).irel, AccessShareLock as LOCKMODE);
    } else {
        table_endscan((*sysscan).scan);
    }

    if !(*sysscan).snapshot.is_null() {
        UnregisterSnapshot((*sysscan).snapshot);
    }

    /*
     * Reset the bsysscan flag at the end of the systable scan.  See detailed
     * comments in xact.c where these variables are declared.
     */
    if TransactionIdIsValid(CheckXidAlive) {
        bsysscan = false;
    }

    pfree(sysscan as *mut c_void);
}

/*
 * systable_beginscan_ordered --- set up for ordered catalog scan
 *
 * These routines have essentially the same API as systable_beginscan etc,
 * except that they guarantee to return multiple matching tuples in
 * index order.  Also, for largely historical reasons, the index to use
 * is opened and locked by the caller, not here.
 *
 * Currently we do not support non-index-based scans here.  (In principle
 * we could do a heapscan and sort, but the uses are in places that
 * probably don't need to still work with corrupted catalog indexes.)
 * For the moment, therefore, these functions are merely the thinest of
 * wrappers around index_beginscan/index_getnext_slot.  The main reason for
 * their existence is to centralize possible future support of lossy operators
 * in catalog scans.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn systable_beginscan_ordered(
    heapRelation: Relation,
    indexRelation: Relation,
    mut snapshot: Snapshot,
    nkeys: c_int,
    key: ScanKey,
) -> SysScanDesc {
    pg_func!(systable_beginscan_ordered);
    let sysscan: SysScanDesc;
    let mut i: c_int;
    let idxkey: ScanKey;

    /* REINDEX can probably be a hard error here ... */
    if ReindexIsProcessingIndex(RelationGetRelid(indexRelation)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot access index \"%s\" while it is being reindexed",
                RelationGetRelationName(indexRelation)
            )
        );
    }
    /* ... but we only throw a warning about violating IgnoreSystemIndexes */
    if IgnoreSystemIndexes {
        elog!(
            WARNING,
            "using index \"%s\" despite IgnoreSystemIndexes",
            RelationGetRelationName(indexRelation)
        );
    }

    sysscan = palloc_object::<SysScanDescData>();

    (*sysscan).heap_rel = heapRelation;
    (*sysscan).irel = indexRelation;
    (*sysscan).slot = table_slot_create(heapRelation, null_mut());

    if snapshot.is_null() {
        let relid: Oid = RelationGetRelid(heapRelation);

        snapshot = RegisterSnapshot(GetCatalogSnapshot(relid));
        (*sysscan).snapshot = snapshot;
    } else {
        /* Caller is responsible for any snapshot. */
        (*sysscan).snapshot = null_mut();
    }

    idxkey = palloc_array::<ScanKeyData>(nkeys as Size);

    /* Convert attribute numbers to be index column numbers. */
    i = 0;
    while i < nkeys {
        let mut j: c_int;

        memcpy(
            idxkey.offset(i as isize) as *mut c_void,
            key.offset(i as isize) as *const c_void,
            size_of::<ScanKeyData>(),
        );

        j = 0;
        while j < IndexRelationGetNumberOfAttributes(indexRelation) as c_int {
            if (*key.offset(i as isize)).sk_attno
                == *(&raw const (*(*indexRelation).rd_index).indkey.values)
                    .cast::<int16>()
                    .offset(j as isize)
            {
                /* j is below indnatts, an int16: the int fits AttrNumber */
                (*idxkey.offset(i as isize)).sk_attno = (j + 1) as AttrNumber;
                break;
            }
            j += 1;
        }
        if j == IndexRelationGetNumberOfAttributes(indexRelation) as c_int {
            elog!(ERROR, "column is not in index");
        }
        i += 1;
    }

    /*
     * If CheckXidAlive is set then set a flag to indicate that system table
     * scan is in-progress.  See detailed comments in xact.c where these
     * variables are declared.
     */
    if TransactionIdIsValid(CheckXidAlive) {
        bsysscan = true;
    }

    (*sysscan).iscan = index_beginscan(
        heapRelation,
        indexRelation,
        snapshot,
        null_mut(),
        nkeys,
        0,
        SO_NONE as uint32,
    );
    index_rescan((*sysscan).iscan, idxkey, nkeys, null_mut(), 0);
    (*sysscan).scan = null_mut();

    pfree(idxkey as *mut c_void);

    sysscan
}

/*
 * systable_getnext_ordered --- get next tuple in an ordered catalog scan
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn systable_getnext_ordered(
    sysscan: SysScanDesc,
    direction: ScanDirection,
) -> HeapTuple {
    pg_func!(systable_getnext_ordered);
    let mut htup: HeapTuple = null_mut();

    Assert!(!(*sysscan).irel.is_null());
    if index_getnext_slot((*sysscan).iscan, direction, (*sysscan).slot) {
        htup = ExecFetchSlotHeapTuple((*sysscan).slot, false, null_mut());
    }

    /* See notes in systable_getnext */
    if !htup.is_null() && (*(*sysscan).iscan).xs_recheck {
        elog!(
            ERROR,
            "system catalog scans with lossy index conditions are not implemented"
        );
    }

    /*
     * Handle the concurrent abort while fetching the catalog tuple during
     * logical streaming of a transaction.
     */
    HandleConcurrentAbort();

    htup
}

/*
 * systable_endscan_ordered --- close scan, release resources
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn systable_endscan_ordered(sysscan: SysScanDesc) {
    if !(*sysscan).slot.is_null() {
        ExecDropSingleTupleTableSlot((*sysscan).slot);
        (*sysscan).slot = null_mut();
    }

    Assert!(!(*sysscan).irel.is_null());
    index_endscan((*sysscan).iscan);
    if !(*sysscan).snapshot.is_null() {
        UnregisterSnapshot((*sysscan).snapshot);
    }

    /*
     * Reset the bsysscan flag at the end of the systable scan.  See detailed
     * comments in xact.c where these variables are declared.
     */
    if TransactionIdIsValid(CheckXidAlive) {
        bsysscan = false;
    }

    pfree(sysscan as *mut c_void);
}

/*
 * systable_inplace_update_begin --- update a row "in place" (overwrite it)
 *
 * Overwriting violates both MVCC and transactional safety, so the uses of
 * this function in Postgres are extremely limited.  This makes no effort to
 * support updating cache key columns or other indexed columns.  Nonetheless
 * we find some places to use it.  See README.tuplock section "Locking to
 * write inplace-updated tables" and later sections for expectations of
 * readers and writers of a table that gets inplace updates.  Standard flow:
 *
 * ... [any slow preparation not requiring oldtup] ...
 * systable_inplace_update_begin([...], &tup, &inplace_state);
 * if (!HeapTupleIsValid(tup))
 *	elog(ERROR, [...]);
 * ... [buffer is exclusive-locked; mutate "tup"] ...
 * if (dirty)
 *	systable_inplace_update_finish(inplace_state, tup);
 * else
 *	systable_inplace_update_cancel(inplace_state);
 *
 * The first several params duplicate the systable_beginscan() param list.
 * "oldtupcopy" is an output parameter, assigned NULL if the key ceases to
 * find a live tuple.  (In PROC_IN_VACUUM, that is a low-probability transient
 * condition.)  If "oldtupcopy" gets non-NULL, you must pass output parameter
 * "state" to systable_inplace_update_finish() or
 * systable_inplace_update_cancel().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn systable_inplace_update_begin(
    relation: Relation,
    indexId: Oid,
    indexOK: bool,
    snapshot: Snapshot,
    nkeys: c_int,
    key: *const ScanKeyData,
    oldtupcopy: *mut HeapTuple,
    state: *mut *mut c_void,
) {
    pg_func!(systable_inplace_update_begin);
    let mut retries: c_int = 0;
    let mut scan: SysScanDesc;
    let mut oldtup: HeapTuple;
    let mut bslot: *mut BufferHeapTupleTableSlot;

    /*
     * For now, we don't allow parallel updates.  Unlike a regular update,
     * this should never create a combo CID, so it might be possible to relax
     * this restriction, but not without more thought and testing.  It's not
     * clear that it would be useful, anyway.
     */
    if IsInParallelMode() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TRANSACTION_STATE),
            errmsg!("cannot update tuples during a parallel operation")
        );
    }

    /*
     * Accept a snapshot argument, for symmetry, but this function advances
     * its snapshot as needed to reach the tail of the updated tuple chain.
     */
    Assert!(snapshot.is_null());

    Assert!(IsInplaceUpdateRelation(relation) || !IsSystemRelation(relation));

    /* Loop for an exclusive-locked buffer of a non-updated tuple. */
    loop {
        let slot: *mut TupleTableSlot;

        CHECK_FOR_INTERRUPTS();

        /*
         * Processes issuing heap_update (e.g. GRANT) at maximum speed could
         * drive us to this error.  A hostile table owner has stronger ways to
         * damage their own table, so that's minor.
         */
        /* retries++ > 10000: the old value is compared; at most 10001 */
        let retries_old: c_int = retries;
        retries += 1;
        if retries_old > 10000 {
            elog!(ERROR, "giving up after too many tries to overwrite row");
        }

        INJECTION_POINT(c"inplace-before-pin".as_ptr(), null_mut());
        scan = systable_beginscan(
            relation,
            indexId,
            indexOK,
            snapshot,
            nkeys,
            /* unconstify(ScanKeyData *, key) */
            key as *mut ScanKeyData,
        );
        oldtup = systable_getnext(scan);
        if !HeapTupleIsValid(oldtup) {
            systable_endscan(scan);
            *oldtupcopy = null_mut();
            return;
        }

        slot = (*scan).slot;
        Assert!(TTS_IS_BUFFERTUPLE(slot));
        bslot = slot as *mut BufferHeapTupleTableSlot;

        /* } while (!heap_inplace_lock(...)); */
        if heap_inplace_lock(
            (*scan).heap_rel,
            (*bslot).base.tuple,
            (*bslot).buffer,
            /*
             * (void (*) (void *)) systable_endscan: the C casts the function,
             * whose parameter is a SysScanDesc, to the callback's type, whose
             * parameter is a void *.
             */
            Some(transmute::<
                unsafe extern "C" fn(SysScanDesc),
                unsafe extern "C" fn(*mut c_void),
            >(systable_endscan)),
            scan as *mut c_void,
        ) {
            break;
        }
    }

    *oldtupcopy = heap_copytuple(oldtup);
    *state = scan as *mut c_void;
}

/*
 * systable_inplace_update_finish --- second phase of inplace update
 *
 * The tuple cannot change size, and therefore its header fields and null
 * bitmap (if any) don't change either.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn systable_inplace_update_finish(state: *mut c_void, tuple: HeapTuple) {
    let scan: SysScanDesc = state as SysScanDesc;
    let relation: Relation = (*scan).heap_rel;
    let slot: *mut TupleTableSlot = (*scan).slot;
    let bslot: *mut BufferHeapTupleTableSlot = slot as *mut BufferHeapTupleTableSlot;
    let oldtup: HeapTuple = (*bslot).base.tuple;
    let buffer: Buffer = (*bslot).buffer;

    heap_inplace_update_and_unlock(relation, oldtup, tuple, buffer);
    systable_endscan(scan);
}

/*
 * systable_inplace_update_cancel --- abandon inplace update
 *
 * This is an alternative to making a no-op update.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn systable_inplace_update_cancel(state: *mut c_void) {
    let scan: SysScanDesc = state as SysScanDesc;
    let relation: Relation = (*scan).heap_rel;
    let slot: *mut TupleTableSlot = (*scan).slot;
    let bslot: *mut BufferHeapTupleTableSlot = slot as *mut BufferHeapTupleTableSlot;
    let oldtup: HeapTuple = (*bslot).base.tuple;
    let buffer: Buffer = (*bslot).buffer;

    heap_inplace_unlock(relation, oldtup, buffer);
    systable_endscan(scan);
}
