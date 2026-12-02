/*-------------------------------------------------------------------------
 *
 * execReplication.rs
 *	  miscellaneous executor routines for logical replication
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/executor/execReplication.rs
 *
 * Ported from execReplication.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int};
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(RelationFindReplTupleByIndex(_, _, _, _, _, _));
pg_check_decl!(RelationFindReplTupleSeq(_, _, _, _));
pg_check_decl!(RelationFindDeletedTupleInfoSeq(_, _, _, _, _, _, _));
pg_check_decl!(RelationFindDeletedTupleInfoByIndex(_, _, _, _, _, _, _, _));
pg_check_decl!(ExecSimpleRelationInsert(_, _, _));
pg_check_decl!(ExecSimpleRelationUpdate(_, _, _, _, _));
pg_check_decl!(ExecSimpleRelationDelete(_, _, _, _));
pg_check_decl!(CheckCmdReplicaIdentity(_, _));
pg_check_decl!(CheckSubscriptionTargetRel(_, _, _, _));

/*
 * The C's forward declarations of tuples_equal and repl_index_key_equal
 * have no counterpart here.
 */

/// `&skey[n]`
#[inline(always)]
unsafe fn skey_at(skey: ScanKey, n: c_int) -> ScanKey {
    skey.offset(n as isize)
}

/*
 * Setup a ScanKey for a search in the relation 'rel' for a tuple 'key' that
 * is setup to match 'rel' (*NOT* idxrel!).
 *
 * Returns how many columns to use for the index scan.
 *
 * This is not a generic routine, idxrel must be PK, RI, or an index that can be
 * used for a REPLICA IDENTITY FULL table. See FindUsableIndexForReplicaIdentityFull()
 * for details.
 *
 * By definition, replication identity of a rel meets all limitations associated
 * with that. Note that any other index could also meet these limitations.
 */
#[allow(unused_variables)]
unsafe fn build_replindex_scan_key(
    skey: ScanKey,
    rel: Relation,
    idxrel: Relation,
    searchslot: *mut TupleTableSlot,
) -> c_int {
    pg_func!(build_replindex_scan_key);
    let mut index_attoff: c_int;
    let mut skey_attoff: c_int = 0;
    let indclassDatum: Datum;
    let opclass: *mut oidvector;
    let indkey: *mut int2vector = &raw mut (*(*idxrel).rd_index).indkey;

    indclassDatum = SysCacheGetAttrNotNull(
        INDEXRELID,
        (*idxrel).rd_indextuple,
        Anum_pg_index_indclass as AttrNumber,
    );
    opclass = DatumGetPointer(indclassDatum) as *mut oidvector;

    /* Build scankey for every non-expression attribute in the index. */
    index_attoff = 0;
    while index_attoff < IndexRelationGetNumberOfKeyAttributes(idxrel) as c_int {
        let operator: Oid;
        let optype: Oid;
        let opfamily: Oid;
        let regop: RegProcedure;
        /* int16 element of indkey->values, promoted to int */
        let table_attno: c_int = *(&raw const (*indkey).values)
            .cast::<int16>()
            .offset(index_attoff as isize) as c_int;
        let eq_strategy: StrategyNumber;

        if !AttributeNumberIsValid(table_attno) {
            /*
             * XXX: Currently, we don't support expressions in the scan key,
             * see code below.
             */
            index_attoff += 1;
            continue;
        }

        /*
         * Load the operator info.  We need this to get the equality operator
         * function for the scan key.
         */
        optype = get_opclass_input_type(
            *(&raw const (*opclass).values)
                .cast::<Oid>()
                .offset(index_attoff as isize),
        );
        opfamily = get_opclass_family(
            *(&raw const (*opclass).values)
                .cast::<Oid>()
                .offset(index_attoff as isize),
        );
        eq_strategy =
            IndexAmTranslateCompareType(COMPARE_EQ, (*(*idxrel).rd_rel).relam, opfamily, false);
        operator = get_opfamily_member(opfamily, optype, optype, eq_strategy as int16);

        if !OidIsValid(operator) {
            elog!(
                ERROR,
                "missing operator %d(%u,%u) in opfamily %u",
                eq_strategy as c_int,
                optype,
                optype,
                opfamily
            );
        }

        regop = get_opcode(operator);

        /* Initialize the scankey. */
        ScanKeyInit(
            skey_at(skey, skey_attoff),
            (index_attoff + 1) as AttrNumber,
            eq_strategy,
            regop,
            *(*searchslot).tts_values.offset((table_attno - 1) as isize),
        );

        (*skey_at(skey, skey_attoff)).sk_collation =
            *(*idxrel).rd_indcollation.offset(index_attoff as isize);

        /* Check for null value. */
        if *(*searchslot).tts_isnull.offset((table_attno - 1) as isize) {
            (*skey_at(skey, skey_attoff)).sk_flags |= SK_ISNULL | SK_SEARCHNULL;
        }

        skey_attoff += 1;
        index_attoff += 1;
    }

    /* There must always be at least one attribute for the index scan. */
    Assert!(skey_attoff > 0);

    skey_attoff
}

/*
 * Helper function to check if it is necessary to re-fetch and lock the tuple
 * due to concurrent modifications. This function should be called after
 * invoking table_tuple_lock.
 */
unsafe fn should_refetch_tuple(res: TM_Result, tmfd: *mut TM_FailureData) -> bool {
    pg_func!(should_refetch_tuple);
    let mut refetch: bool = false;

    match res {
        TM_Ok => {}
        TM_Updated => {
            /* XXX: Improve handling here */
            if ItemPointerIndicatesMovedPartitions(&raw const (*tmfd).ctid) {
                ereport!(
                    LOG,
                    errcode(ERRCODE_T_R_SERIALIZATION_FAILURE),
                    errmsg!(
                        "tuple to be locked was already moved to another partition due to concurrent update, retrying"
                    )
                );
            } else {
                ereport!(
                    LOG,
                    errcode(ERRCODE_T_R_SERIALIZATION_FAILURE),
                    errmsg!("concurrent update, retrying")
                );
            }
            refetch = true;
        }
        TM_Deleted => {
            /* XXX: Improve handling here */
            ereport!(
                LOG,
                errcode(ERRCODE_T_R_SERIALIZATION_FAILURE),
                errmsg!("concurrent delete, retrying")
            );
            refetch = true;
        }
        TM_Invisible => {
            elog!(ERROR, "attempted to lock invisible tuple");
        }
        _ => {
            elog!(ERROR, "unexpected table_tuple_lock status: %u", res);
        }
    }

    refetch
}

/*
 * Search the relation 'rel' for tuple using the index.
 *
 * If a matching tuple is found, lock it with lockmode, fill the slot with its
 * contents, and return true.  Return false otherwise.
 *
 * 'skipduplicates' specifies whether the first matching tuple can be used
 * without comparing it against 'searchslot', unless the index scan sets
 * xs_recheck (as with a lossy GiST index for WITHOUT OVERLAPS), in which case
 * only the index key columns are compared, using the index's own equality
 * semantics. If false, all matching tuples are compared against 'searchslot',
 * which must contain a complete row.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationFindReplTupleByIndex(
    rel: Relation,
    idxoid: Oid,
    skipduplicates: bool,
    lockmode: LockTupleMode,
    searchslot: *mut TupleTableSlot,
    outslot: *mut TupleTableSlot,
) -> bool {
    let mut skey: MaybeUninit<[ScanKeyData; INDEX_MAX_KEYS as usize]> = MaybeUninit::uninit();
    let skey_attoff: c_int;
    let scan: IndexScanDesc;
    let mut snap: SnapshotData = core::mem::zeroed(); /* uninitialized in the C */
    let mut xwait: TransactionId;
    let idxrel: Relation;
    let mut found: bool;
    let mut eq: *mut *mut TypeCacheEntry = null_mut();

    /* Open the index. */
    idxrel = index_open(idxoid, RowExclusiveLock);

    InitDirtySnapshot(&raw mut snap);

    /* Build scan key. */
    skey_attoff = build_replindex_scan_key(
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        rel,
        idxrel,
        searchslot,
    );

    /* Start an index scan. */
    scan = index_beginscan(
        rel,
        idxrel,
        &raw mut snap,
        null_mut(),
        skey_attoff,
        0,
        SO_NONE as uint32,
    );

    'retry: loop {
        found = false;

        index_rescan(
            scan,
            skey.as_mut_ptr().cast::<ScanKeyData>(),
            skey_attoff,
            null_mut(),
            0,
        );

        /* Try to find the tuple */
        while index_getnext_slot(scan, ForwardScanDirection, outslot) {
            /*
             * Avoid expensive equality check if the index is primary key or
             * replica identity index, unless the index scan indicates that a
             * recheck is needed.
             */
            if !skipduplicates {
                if eq.is_null() {
                    eq = palloc0_array::<*mut TypeCacheEntry>(
                        (*(*outslot).tts_tupleDescriptor).natts as Size,
                    );
                }

                if !tuples_equal(outslot, searchslot, eq, null_mut()) {
                    continue;
                }
            } else if (*scan).xs_recheck
                && !repl_index_key_equal(
                    idxrel,
                    outslot,
                    searchslot,
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                )
            {
                continue;
            }

            ExecMaterializeSlot(outslot);

            xwait = if TransactionIdIsValid(snap.xmin) {
                snap.xmin
            } else {
                snap.xmax
            };

            /*
             * If the tuple is locked, wait for locking transaction to finish and
             * retry.
             */
            if TransactionIdIsValid(xwait) {
                XactLockTableWait(xwait, null_mut(), null_mut(), XLTW_None);
                continue 'retry;
            }

            /* Found our tuple and it's not locked */
            found = true;
            break;
        }

        /* Found tuple, try to lock it in the lockmode. */
        if found {
            let mut tmfd: MaybeUninit<TM_FailureData> = MaybeUninit::uninit();
            let res: TM_Result;

            PushActiveSnapshot(GetLatestSnapshot());

            res = table_tuple_lock(
                rel,
                &raw mut (*outslot).tts_tid,
                GetActiveSnapshot(),
                outslot,
                GetCurrentCommandId(false),
                lockmode,
                LockWaitBlock,
                0, /* don't follow updates */
                tmfd.as_mut_ptr(),
            );

            PopActiveSnapshot();

            if should_refetch_tuple(res, tmfd.as_mut_ptr()) {
                continue 'retry;
            }
        }

        break;
    }

    index_endscan(scan);

    /* Don't release lock until commit. */
    index_close(idxrel, NoLock);

    found
}

/*
 * Compare the tuples in the slots by checking if they have equal values.
 *
 * If 'columns' is not null, only the columns specified within it will be
 * considered for the equality check, ignoring all other columns.
 */
unsafe fn tuples_equal(
    slot1: *mut TupleTableSlot,
    slot2: *mut TupleTableSlot,
    eq: *mut *mut TypeCacheEntry,
    columns: *mut Bitmapset,
) -> bool {
    pg_func!(tuples_equal);
    let mut attrnum: c_int;

    Assert!((*(*slot1).tts_tupleDescriptor).natts == (*(*slot2).tts_tupleDescriptor).natts);

    slot_getallattrs(slot1);
    slot_getallattrs(slot2);

    /* Check equality of the attributes. */
    attrnum = 0;
    while attrnum < (*(*slot1).tts_tupleDescriptor).natts {
        let att: Form_pg_attribute;
        let mut typentry: *mut TypeCacheEntry;

        att = TupleDescAttr((*slot1).tts_tupleDescriptor, attrnum);

        /*
         * Ignore dropped and generated columns as the publisher doesn't send
         * those
         */
        if (*att).attisdropped || (*att).attgenerated != 0 {
            attrnum += 1;
            continue;
        }

        /*
         * Ignore columns that are not listed for checking.
         */
        if !columns.is_null()
            && !bms_is_member(
                (*att).attnum as c_int - FirstLowInvalidHeapAttributeNumber,
                columns,
            )
        {
            attrnum += 1;
            continue;
        }

        /*
         * If one value is NULL and other is not, then they are certainly not
         * equal
         */
        if *(*slot1).tts_isnull.offset(attrnum as isize)
            != *(*slot2).tts_isnull.offset(attrnum as isize)
        {
            return false;
        }

        /*
         * If both are NULL, they can be considered equal.
         */
        if *(*slot1).tts_isnull.offset(attrnum as isize)
            || *(*slot2).tts_isnull.offset(attrnum as isize)
        {
            attrnum += 1;
            continue;
        }

        typentry = *eq.offset(attrnum as isize);
        if typentry.is_null() {
            typentry = lookup_type_cache((*att).atttypid, TYPECACHE_EQ_OPR_FINFO);
            if !OidIsValid((*typentry).eq_opr_finfo.fn_oid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_FUNCTION),
                    errmsg!(
                        "could not identify an equality operator for type %s",
                        format_type_be((*att).atttypid)
                    )
                );
            }
            *eq.offset(attrnum as isize) = typentry;
        }

        if !DatumGetBool(FunctionCall2Coll(
            &raw mut (*typentry).eq_opr_finfo,
            (*att).attcollation,
            *(*slot1).tts_values.offset(attrnum as isize),
            *(*slot2).tts_values.offset(attrnum as isize),
        )) {
            return false;
        }

        attrnum += 1;
    }

    true
}

/*
 * Compare the key columns of index 'idxrel' between the two slots, using the
 * equality operators and collations of the scan key 'skey' built by
 * build_replindex_scan_key().
 */
unsafe fn repl_index_key_equal(
    idxrel: Relation,
    slot1: *mut TupleTableSlot,
    slot2: *mut TupleTableSlot,
    skey: ScanKey,
) -> bool {
    Assert!((*(*slot1).tts_tupleDescriptor).natts == (*(*slot2).tts_tupleDescriptor).natts);

    let mut i: c_int = 0;
    while i < (*(*idxrel).rd_index).indnkeyatts as c_int {
        let keycol: AttrNumber = *(&raw const (*(*idxrel).rd_index).indkey.values)
            .cast::<int16>()
            .offset(i as isize);
        let value1: Datum;
        let value2: Datum;
        let mut isnull1: bool = false;
        let mut isnull2: bool = false;

        value1 = slot_getattr(slot1, keycol as c_int, &raw mut isnull1);
        value2 = slot_getattr(slot2, keycol as c_int, &raw mut isnull2);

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
        if isnull1 || isnull2 {
            i += 1;
            continue;
        }

        if !DatumGetBool(FunctionCall2Coll(
            &raw mut (*skey_at(skey, i)).sk_func,
            (*skey_at(skey, i)).sk_collation,
            value1,
            value2,
        )) {
            return false;
        }

        i += 1;
    }

    true
}

/*
 * Search the relation 'rel' for tuple using the sequential scan.
 *
 * If a matching tuple is found, lock it with lockmode, fill the slot with its
 * contents, and return true.  Return false otherwise.
 *
 * Note that this stops on the first matching tuple.
 *
 * This can obviously be quite slow on tables that have more than few rows.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationFindReplTupleSeq(
    rel: Relation,
    lockmode: LockTupleMode,
    searchslot: *mut TupleTableSlot,
    outslot: *mut TupleTableSlot,
) -> bool {
    let scanslot: *mut TupleTableSlot;
    let scan: TableScanDesc;
    let mut snap: SnapshotData = core::mem::zeroed(); /* uninitialized in the C */
    let eq: *mut *mut TypeCacheEntry;
    let mut xwait: TransactionId;
    let mut found: bool;
    let desc: TupleDesc = RelationGetDescr(rel); /* PG_USED_FOR_ASSERTS_ONLY */

    Assert!(equalTupleDescs(desc, (*outslot).tts_tupleDescriptor));

    eq = palloc0_array::<*mut TypeCacheEntry>((*(*outslot).tts_tupleDescriptor).natts as Size);

    /* Start a heap scan. */
    InitDirtySnapshot(&raw mut snap);
    scan = table_beginscan(rel, &raw mut snap, 0, null_mut(), SO_NONE as uint32);
    scanslot = table_slot_create(rel, null_mut());

    'retry: loop {
        found = false;

        table_rescan(scan, null_mut());

        /* Try to find the tuple */
        while table_scan_getnextslot(scan, ForwardScanDirection, scanslot) {
            if !tuples_equal(scanslot, searchslot, eq, null_mut()) {
                continue;
            }

            found = true;
            ExecCopySlot(outslot, scanslot);

            xwait = if TransactionIdIsValid(snap.xmin) {
                snap.xmin
            } else {
                snap.xmax
            };

            /*
             * If the tuple is locked, wait for locking transaction to finish and
             * retry.
             */
            if TransactionIdIsValid(xwait) {
                XactLockTableWait(xwait, null_mut(), null_mut(), XLTW_None);
                continue 'retry;
            }

            /* Found our tuple and it's not locked */
            break;
        }

        /* Found tuple, try to lock it in the lockmode. */
        if found {
            let mut tmfd: MaybeUninit<TM_FailureData> = MaybeUninit::uninit();
            let res: TM_Result;

            PushActiveSnapshot(GetLatestSnapshot());

            res = table_tuple_lock(
                rel,
                &raw mut (*outslot).tts_tid,
                GetActiveSnapshot(),
                outslot,
                GetCurrentCommandId(false),
                lockmode,
                LockWaitBlock,
                0, /* don't follow updates */
                tmfd.as_mut_ptr(),
            );

            PopActiveSnapshot();

            if should_refetch_tuple(res, tmfd.as_mut_ptr()) {
                continue 'retry;
            }
        }

        break;
    }

    table_endscan(scan);
    ExecDropSingleTupleTableSlot(scanslot);

    found
}

/*
 * Build additional index information necessary for conflict detection.
 */
unsafe fn BuildConflictIndexInfo(resultRelInfo: *mut ResultRelInfo, conflictindex: Oid) {
    let mut i: c_int = 0;
    while i < (*resultRelInfo).ri_NumIndices {
        let indexRelation: Relation = *(*resultRelInfo).ri_IndexRelationDescs.offset(i as isize);
        let indexRelationInfo: *mut IndexInfo =
            *(*resultRelInfo).ri_IndexRelationInfo.offset(i as isize);

        if conflictindex != RelationGetRelid(indexRelation) {
            i += 1;
            continue;
        }

        /*
         * This Assert will fail if BuildSpeculativeIndexInfo() is called
         * twice for the given index.
         */
        Assert!((*indexRelationInfo).ii_UniqueOps.is_null());

        BuildSpeculativeIndexInfo(indexRelation, indexRelationInfo);

        i += 1;
    }
}

/*
 * If the tuple is recently dead and was deleted by a transaction with a newer
 * commit timestamp than previously recorded, update the associated transaction
 * ID, commit time, and origin. This helps ensure that conflict detection uses
 * the most recent and relevant deletion metadata.
 */
unsafe fn update_most_recent_deletion_info(
    scanslot: *mut TupleTableSlot,
    oldestxmin: TransactionId,
    delete_xid: *mut TransactionId,
    delete_time: *mut TimestampTz,
    delete_origin: *mut ReplOriginId,
) {
    let hslot: *mut BufferHeapTupleTableSlot;
    let tuple: HeapTuple;
    let buf: Buffer;
    let mut recently_dead: bool = false;
    let xmax: TransactionId;
    let mut localts: TimestampTz = 0; /* uninitialized in the C */
    let mut localorigin: ReplOriginId = 0; /* uninitialized in the C */

    hslot = scanslot as *mut BufferHeapTupleTableSlot;

    tuple = ExecFetchSlotHeapTuple(scanslot, false, null_mut());
    buf = (*hslot).buffer;

    LockBuffer(buf, BUFFER_LOCK_SHARE);

    /*
     * We do not consider HEAPTUPLE_DEAD status because it indicates either
     * tuples whose inserting transaction was aborted (meaning there is no
     * commit timestamp or origin), or tuples deleted by a transaction older
     * than oldestxmin, making it safe to ignore them during conflict
     * detection (See comments atop worker.c for details).
     */
    if HeapTupleSatisfiesVacuum(tuple, oldestxmin, buf) == HEAPTUPLE_RECENTLY_DEAD {
        recently_dead = true;
    }

    LockBuffer(buf, BUFFER_LOCK_UNLOCK);

    if !recently_dead {
        return;
    }

    xmax = HeapTupleHeaderGetUpdateXid((*tuple).t_data);
    if !TransactionIdIsValid(xmax) {
        return;
    }

    /* Select the dead tuple with the most recent commit timestamp */
    if TransactionIdGetCommitTsData(xmax, &raw mut localts, &raw mut localorigin)
        && TimestampDifferenceExceeds(*delete_time, localts, 0)
    {
        *delete_xid = xmax;
        *delete_time = localts;
        *delete_origin = localorigin;
    }
}

/*
 * Searches the relation 'rel' for the most recently deleted tuple that matches
 * the values in 'searchslot' and is not yet removable by VACUUM. The function
 * returns the transaction ID, origin, and commit timestamp of the transaction
 * that deleted this tuple.
 *
 * If 'identidxoid' is valid, it is the replica identity or primary key
 * index, and only its key columns are compared. Otherwise, all columns are
 * compared.
 *
 * 'oldestxmin' acts as a cutoff transaction ID. Tuples deleted by transactions
 * with IDs >= 'oldestxmin' are considered recently dead and are eligible for
 * conflict detection.
 *
 * Instead of stopping at the first match, we scan all matching dead tuples to
 * identify most recent deletion. This is crucial because only the latest
 * deletion is relevant for resolving conflicts.
 *
 * For example, consider a scenario on the subscriber where a row is deleted,
 * re-inserted, and then deleted again only on the subscriber:
 *
 *   - (pk, 1) - deleted at 9:00,
 *   - (pk, 1) - deleted at 9:02,
 *
 * Now, a remote update arrives: (pk, 1) -> (pk, 2), timestamped at 9:01.
 *
 * If we mistakenly return the older deletion (9:00), the system may wrongly
 * apply the remote update using a last-update-wins strategy. Instead, we must
 * recognize the more recent deletion at 9:02 and skip the update. See
 * comments atop worker.c for details. Note, as of now, conflict resolution
 * is not implemented. Consequently, the system may incorrectly report the
 * older tuple as the conflicted one, leading to misleading results.
 *
 * The commit timestamp of the deleting transaction is used to determine which
 * tuple was deleted most recently.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationFindDeletedTupleInfoSeq(
    rel: Relation,
    identidxoid: Oid,
    searchslot: *mut TupleTableSlot,
    oldestxmin: TransactionId,
    delete_xid: *mut TransactionId,
    delete_origin: *mut ReplOriginId,
    delete_time: *mut TimestampTz,
) -> bool {
    let scanslot: *mut TupleTableSlot;
    let scan: TableScanDesc;
    let eq: *mut *mut TypeCacheEntry;
    let mut indexbitmap: *mut Bitmapset = null_mut();
    let desc: TupleDesc = RelationGetDescr(rel); /* PG_USED_FOR_ASSERTS_ONLY */

    Assert!(equalTupleDescs(desc, (*searchslot).tts_tupleDescriptor));

    *delete_xid = InvalidTransactionId;
    *delete_origin = InvalidReplOriginId as ReplOriginId;
    *delete_time = 0;

    /*
     * If the caller's replica identity key or primary key is unusable for
     * locating deleted tuples (see IsIndexUsableForFindingDeletedTuple), a
     * full table scan becomes necessary. In such cases, comparing the entire
     * tuple is not required, since the remote tuple might not include all
     * column values. Instead, the indexed columns alone are sufficient to
     * identify the target tuple (see logicalrep_rel_mark_updatable).
     */
    if OidIsValid(identidxoid) {
        /* The index must have been locked already */
        let idxrel: Relation = index_open(identidxoid, NoLock);

        /*
         * The index may no longer be the replica identity if DROP INDEX
         * CONCURRENTLY or REINDEX CONCURRENTLY ran meanwhile, but it stays
         * unique and non-partial, which is all we rely on. See
         * FindReplTupleInLocalRel().
         */
        Assert!((*(*idxrel).rd_index).indisunique);
        Assert!(heap_attisnull(
            (*idxrel).rd_indextuple,
            Anum_pg_index_indpred,
            null_mut()
        ));

        let mut i: c_int = 0;
        while i < (*(*idxrel).rd_index).indnkeyatts as c_int {
            /* the int16 element promoted to int */
            indexbitmap = bms_add_member(
                indexbitmap,
                *(&raw const (*(*idxrel).rd_index).indkey.values)
                    .cast::<int16>()
                    .offset(i as isize) as c_int
                    - FirstLowInvalidHeapAttributeNumber,
            );
            i += 1;
        }

        index_close(idxrel, NoLock);
    }

    eq = palloc0_array::<*mut TypeCacheEntry>((*(*searchslot).tts_tupleDescriptor).natts as Size);

    /*
     * Start a heap scan using SnapshotAny to identify dead tuples that are
     * not visible under a standard MVCC snapshot. Tuples from transactions
     * not yet committed or those just committed prior to the scan are
     * excluded in update_most_recent_deletion_info().
     */
    scan = table_beginscan(rel, SnapshotAny(), 0, null_mut(), SO_NONE as uint32);
    scanslot = table_slot_create(rel, null_mut());

    table_rescan(scan, null_mut());

    /* Try to find the tuple */
    while table_scan_getnextslot(scan, ForwardScanDirection, scanslot) {
        if !tuples_equal(scanslot, searchslot, eq, indexbitmap) {
            continue;
        }

        update_most_recent_deletion_info(
            scanslot,
            oldestxmin,
            delete_xid,
            delete_time,
            delete_origin,
        );
    }

    table_endscan(scan);
    ExecDropSingleTupleTableSlot(scanslot);

    *delete_time != 0
}

/*
 * Similar to RelationFindDeletedTupleInfoSeq() but using index scan to locate
 * the deleted tuple.
 *
 * 'skipduplicates' works as in RelationFindReplTupleByIndex().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationFindDeletedTupleInfoByIndex(
    rel: Relation,
    idxoid: Oid,
    skipduplicates: bool,
    searchslot: *mut TupleTableSlot,
    oldestxmin: TransactionId,
    delete_xid: *mut TransactionId,
    delete_origin: *mut ReplOriginId,
    delete_time: *mut TimestampTz,
) -> bool {
    let idxrel: Relation;
    let mut skey: MaybeUninit<[ScanKeyData; INDEX_MAX_KEYS as usize]> = MaybeUninit::uninit();
    let skey_attoff: c_int;
    let scan: IndexScanDesc;
    let scanslot: *mut TupleTableSlot;
    let mut eq: *mut *mut TypeCacheEntry = null_mut();
    let desc: TupleDesc = RelationGetDescr(rel); /* PG_USED_FOR_ASSERTS_ONLY */

    Assert!(equalTupleDescs(desc, (*searchslot).tts_tupleDescriptor));
    Assert!(OidIsValid(idxoid));

    *delete_xid = InvalidTransactionId;
    *delete_time = 0;
    *delete_origin = InvalidReplOriginId as ReplOriginId;

    scanslot = table_slot_create(rel, null_mut());

    idxrel = index_open(idxoid, RowExclusiveLock);

    /* Build scan key. */
    skey_attoff = build_replindex_scan_key(
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        rel,
        idxrel,
        searchslot,
    );

    /*
     * Start an index scan using SnapshotAny to identify dead tuples that are
     * not visible under a standard MVCC snapshot. Tuples from transactions
     * not yet committed or those just committed prior to the scan are
     * excluded in update_most_recent_deletion_info().
     */
    scan = index_beginscan(
        rel,
        idxrel,
        SnapshotAny(),
        null_mut(),
        skey_attoff,
        0,
        SO_NONE as uint32,
    );

    index_rescan(
        scan,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        skey_attoff,
        null_mut(),
        0,
    );

    /* Try to find the tuple */
    while index_getnext_slot(scan, ForwardScanDirection, scanslot) {
        /*
         * Avoid expensive equality check if the index is primary key or
         * replica identity index, unless the index scan indicates that a
         * recheck is needed.
         */
        if !skipduplicates {
            if eq.is_null() {
                eq = palloc0_array::<*mut TypeCacheEntry>(
                    (*(*scanslot).tts_tupleDescriptor).natts as Size,
                );
            }

            if !tuples_equal(scanslot, searchslot, eq, null_mut()) {
                continue;
            }
        } else if (*scan).xs_recheck
            && !repl_index_key_equal(
                idxrel,
                scanslot,
                searchslot,
                skey.as_mut_ptr().cast::<ScanKeyData>(),
            )
        {
            continue;
        }

        update_most_recent_deletion_info(
            scanslot,
            oldestxmin,
            delete_xid,
            delete_time,
            delete_origin,
        );
    }

    index_endscan(scan);

    index_close(idxrel, NoLock);

    ExecDropSingleTupleTableSlot(scanslot);

    *delete_time != 0
}

/*
 * Find the tuple that violates the passed unique index (conflictindex).
 *
 * If the conflicting tuple is found return true, otherwise false.
 *
 * We lock the tuple to avoid getting it deleted before the caller can fetch
 * the required information. Note that if the tuple is deleted before a lock
 * is acquired, we will retry to find the conflicting tuple again.
 */
unsafe fn FindConflictTuple(
    resultRelInfo: *mut ResultRelInfo,
    estate: *mut EState,
    conflictindex: Oid,
    slot: *mut TupleTableSlot,
    conflictslot: *mut *mut TupleTableSlot,
) -> bool {
    let rel: Relation = (*resultRelInfo).ri_RelationDesc;
    let mut conflictTid: MaybeUninit<ItemPointerData> = MaybeUninit::uninit();
    let mut tmfd: MaybeUninit<TM_FailureData> = MaybeUninit::uninit();
    let mut res: TM_Result;

    *conflictslot = null_mut();

    /*
     * Build additional information required to check constraints violations.
     * See check_exclusion_or_unique_constraint().
     */
    BuildConflictIndexInfo(resultRelInfo, conflictindex);

    'retry: loop {
        if ExecCheckIndexConstraints(
            resultRelInfo,
            slot,
            estate,
            conflictTid.as_mut_ptr(),
            &raw const (*slot).tts_tid,
            list_make1_oid(conflictindex),
        ) {
            if !(*conflictslot).is_null() {
                ExecDropSingleTupleTableSlot(*conflictslot);
            }

            *conflictslot = null_mut();
            return false;
        }

        *conflictslot = table_slot_create(rel, null_mut());

        PushActiveSnapshot(GetLatestSnapshot());

        res = table_tuple_lock(
            rel,
            conflictTid.as_mut_ptr(),
            GetActiveSnapshot(),
            *conflictslot,
            GetCurrentCommandId(false),
            LockTupleShare,
            LockWaitBlock,
            0, /* don't follow updates */
            tmfd.as_mut_ptr(),
        );

        PopActiveSnapshot();

        if should_refetch_tuple(res, tmfd.as_mut_ptr()) {
            continue 'retry;
        }

        break;
    }

    true
}

/*
 * Check all the unique indexes in 'recheckIndexes' for conflict with the
 * tuple in 'remoteslot' and report if found.
 */
unsafe fn CheckAndReportConflict(
    resultRelInfo: *mut ResultRelInfo,
    estate: *mut EState,
    type_: ConflictType,
    recheckIndexes: *mut List,
    searchslot: *mut TupleTableSlot,
    remoteslot: *mut TupleTableSlot,
) {
    let mut conflicttuples: *mut List = NIL;
    let mut conflictslot: *mut TupleTableSlot = null_mut(); /* uninitialized in the C */

    /* Check all the unique indexes for conflicts */
    foreach_oid!(
        uniqueidx,
        uniqueidx__state,
        (*resultRelInfo).ri_onConflictArbiterIndexes,
        {
            if list_member_oid(recheckIndexes, uniqueidx)
                && FindConflictTuple(
                    resultRelInfo,
                    estate,
                    uniqueidx,
                    remoteslot,
                    &raw mut conflictslot,
                )
            {
                let conflicttuple: *mut ConflictTupleInfo = palloc0_object::<ConflictTupleInfo>();

                (*conflicttuple).slot = conflictslot;
                (*conflicttuple).indexoid = uniqueidx;

                GetTupleTransactionInfo(
                    conflictslot,
                    &raw mut (*conflicttuple).xmin,
                    &raw mut (*conflicttuple).origin,
                    &raw mut (*conflicttuple).ts,
                );

                conflicttuples = lappend(conflicttuples, conflicttuple as *mut core::ffi::c_void);
            }
        }
    );

    /* Report the conflict, if found */
    if !conflicttuples.is_null() {
        ReportApplyConflict(
            estate,
            resultRelInfo,
            ERROR as c_int,
            if list_length(conflicttuples) > 1 {
                CT_MULTIPLE_UNIQUE_CONFLICTS
            } else {
                type_
            },
            searchslot,
            remoteslot,
            conflicttuples,
        );
    }
}

/*
 * Insert tuple represented in the slot to the relation, update the indexes,
 * and execute any constraints and per-row triggers.
 *
 * Caller is responsible for opening the indexes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSimpleRelationInsert(
    resultRelInfo: *mut ResultRelInfo,
    estate: *mut EState,
    slot: *mut TupleTableSlot,
) {
    let mut skip_tuple: bool = false;
    let rel: Relation = (*resultRelInfo).ri_RelationDesc;

    /* For now we support only tables. */
    Assert!((*(*rel).rd_rel).relkind == RELKIND_RELATION as c_char);

    CheckCmdReplicaIdentity(rel, CMD_INSERT);

    /* BEFORE ROW INSERT Triggers */
    if !(*resultRelInfo).ri_TrigDesc.is_null()
        && (*(*resultRelInfo).ri_TrigDesc).trig_insert_before_row
    {
        if !ExecBRInsertTriggers(estate, resultRelInfo, slot) {
            skip_tuple = true; /* "do nothing" */
        }
    }

    if !skip_tuple {
        let mut recheckIndexes: *mut List = NIL;
        let conflictindexes: *mut List;
        let mut conflict: bool = false;

        /* Compute stored generated columns */
        if !(*(*rel).rd_att).constr.is_null() && (*(*(*rel).rd_att).constr).has_generated_stored {
            ExecComputeStoredGenerated(resultRelInfo, estate, slot, CMD_INSERT);
        }

        /* Check the constraints of the tuple */
        if !(*(*rel).rd_att).constr.is_null() {
            ExecConstraints(resultRelInfo, slot, estate);
        }
        if (*(*rel).rd_rel).relispartition {
            ExecPartitionCheck(resultRelInfo, slot, estate, true);
        }

        /* OK, store the tuple and create index entries for it */
        simple_table_tuple_insert((*resultRelInfo).ri_RelationDesc, slot);

        conflictindexes = (*resultRelInfo).ri_onConflictArbiterIndexes;

        if (*resultRelInfo).ri_NumIndices > 0 {
            let flags: uint32;

            if conflictindexes != NIL {
                flags = EIIT_NO_DUPE_ERROR as uint32;
            } else {
                flags = 0;
            }
            recheckIndexes = ExecInsertIndexTuples(
                resultRelInfo,
                estate,
                flags,
                slot,
                conflictindexes,
                &raw mut conflict,
            );
        }

        /*
         * Checks the conflict indexes to fetch the conflicting local row and
         * reports the conflict. We perform this check here, instead of
         * performing an additional index scan before the actual insertion and
         * reporting the conflict if any conflicting rows are found. This is
         * to avoid the overhead of executing the extra scan for each INSERT
         * operation, even when no conflict arises, which could introduce
         * significant overhead to replication, particularly in cases where
         * conflicts are rare.
         *
         * XXX OTOH, this could lead to clean-up effort for dead tuples added
         * in heap and index in case of conflicts. But as conflicts shouldn't
         * be a frequent thing so we preferred to save the performance
         * overhead of extra scan before each insertion.
         */
        if conflict {
            CheckAndReportConflict(
                resultRelInfo,
                estate,
                CT_INSERT_EXISTS,
                recheckIndexes,
                null_mut(),
                slot,
            );
        }

        /* AFTER ROW INSERT Triggers */
        ExecARInsertTriggers(estate, resultRelInfo, slot, recheckIndexes, null_mut());

        /*
         * XXX we should in theory pass a TransitionCaptureState object to the
         * above to capture transition tuples, but after statement triggers
         * don't actually get fired by replication yet anyway
         */

        list_free(recheckIndexes);
    }
}

/*
 * Find the searchslot tuple and update it with data in the slot,
 * update the indexes, and execute any constraints and per-row triggers.
 *
 * Caller is responsible for opening the indexes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSimpleRelationUpdate(
    resultRelInfo: *mut ResultRelInfo,
    estate: *mut EState,
    epqstate: *mut EPQState,
    searchslot: *mut TupleTableSlot,
    slot: *mut TupleTableSlot,
) {
    let mut skip_tuple: bool = false;
    let rel: Relation = (*resultRelInfo).ri_RelationDesc;
    let tid: ItemPointer = &raw mut (*searchslot).tts_tid;

    /*
     * Relations that must not be a logical replication target are rejected
     * before we get here; see CheckSubscriptionTargetRel().
     */
    Assert!((*(*rel).rd_rel).relkind == RELKIND_RELATION as c_char);
    Assert!(!IsCatalogRelation(rel));

    CheckCmdReplicaIdentity(rel, CMD_UPDATE);

    /* BEFORE ROW UPDATE Triggers */
    if !(*resultRelInfo).ri_TrigDesc.is_null()
        && (*(*resultRelInfo).ri_TrigDesc).trig_update_before_row
    {
        if !ExecBRUpdateTriggers(
            estate,
            epqstate,
            resultRelInfo,
            tid,
            null_mut(),
            slot,
            null_mut(),
            null_mut(),
            false,
        ) {
            skip_tuple = true; /* "do nothing" */
        }
    }

    if !skip_tuple {
        let mut recheckIndexes: *mut List = NIL;
        let mut update_indexes: TU_UpdateIndexes = 0; /* uninitialized in the C */
        let conflictindexes: *mut List;
        let mut conflict: bool = false;

        /* Compute stored generated columns */
        if !(*(*rel).rd_att).constr.is_null() && (*(*(*rel).rd_att).constr).has_generated_stored {
            ExecComputeStoredGenerated(resultRelInfo, estate, slot, CMD_UPDATE);
        }

        /* Check the constraints of the tuple */
        if !(*(*rel).rd_att).constr.is_null() {
            ExecConstraints(resultRelInfo, slot, estate);
        }
        if (*(*rel).rd_rel).relispartition {
            ExecPartitionCheck(resultRelInfo, slot, estate, true);
        }

        simple_table_tuple_update(
            rel,
            tid,
            slot,
            (*estate).es_snapshot,
            &raw mut update_indexes,
        );

        conflictindexes = (*resultRelInfo).ri_onConflictArbiterIndexes;

        if (*resultRelInfo).ri_NumIndices > 0 && update_indexes != TU_None {
            let mut flags: uint32 = EIIT_IS_UPDATE as uint32;

            if conflictindexes != NIL {
                flags |= EIIT_NO_DUPE_ERROR as uint32;
            }
            if update_indexes == TU_Summarizing {
                flags |= EIIT_ONLY_SUMMARIZING as uint32;
            }
            recheckIndexes = ExecInsertIndexTuples(
                resultRelInfo,
                estate,
                flags,
                slot,
                conflictindexes,
                &raw mut conflict,
            );
        }

        /*
         * Refer to the comments above the call to CheckAndReportConflict() in
         * ExecSimpleRelationInsert to understand why this check is done at
         * this point.
         */
        if conflict {
            CheckAndReportConflict(
                resultRelInfo,
                estate,
                CT_UPDATE_EXISTS,
                recheckIndexes,
                searchslot,
                slot,
            );
        }

        /* AFTER ROW UPDATE Triggers */
        ExecARUpdateTriggers(
            estate,
            resultRelInfo,
            null_mut(),
            null_mut(),
            tid,
            null_mut(),
            slot,
            recheckIndexes,
            null_mut(),
            false,
        );

        list_free(recheckIndexes);
    }
}

/*
 * Find the searchslot tuple and delete it, and execute any constraints
 * and per-row triggers.
 *
 * Caller is responsible for opening the indexes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSimpleRelationDelete(
    resultRelInfo: *mut ResultRelInfo,
    estate: *mut EState,
    epqstate: *mut EPQState,
    searchslot: *mut TupleTableSlot,
) {
    let mut skip_tuple: bool = false;
    let rel: Relation = (*resultRelInfo).ri_RelationDesc;
    let tid: ItemPointer = &raw mut (*searchslot).tts_tid;

    CheckCmdReplicaIdentity(rel, CMD_DELETE);

    /* BEFORE ROW DELETE Triggers */
    if !(*resultRelInfo).ri_TrigDesc.is_null()
        && (*(*resultRelInfo).ri_TrigDesc).trig_delete_before_row
    {
        skip_tuple = !ExecBRDeleteTriggers(
            estate,
            epqstate,
            resultRelInfo,
            tid,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            false,
        );
    }

    if !skip_tuple {
        /* OK, delete the tuple */
        simple_table_tuple_delete(rel, tid, (*estate).es_snapshot);

        /* AFTER ROW DELETE Triggers */
        ExecARDeleteTriggers(estate, resultRelInfo, tid, null_mut(), null_mut(), false);
    }
}

/*
 * Check if command can be executed with current replica identity.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckCmdReplicaIdentity(rel: Relation, cmd: CmdType) {
    pg_func!(CheckCmdReplicaIdentity);
    let mut pubdesc: PublicationDesc = core::mem::zeroed(); /* uninitialized in the C */

    /*
     * Skip checking the replica identity for partitioned tables, because the
     * operations are actually performed on the leaf partitions.
     */
    if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        return;
    }

    /* We only need to do checks for UPDATE and DELETE. */
    if cmd != CMD_UPDATE && cmd != CMD_DELETE {
        return;
    }

    /*
     * It is only safe to execute UPDATE/DELETE if the relation does not
     * publish UPDATEs or DELETEs, or all the following conditions are
     * satisfied:
     *
     * 1. All columns, referenced in the row filters from publications which
     * the relation is in, are valid - i.e. when all referenced columns are
     * part of REPLICA IDENTITY.
     *
     * 2. All columns, referenced in the column lists are valid - i.e. when
     * all columns referenced in the REPLICA IDENTITY are covered by the
     * column list.
     *
     * 3. All generated columns in REPLICA IDENTITY of the relation, are valid
     * - i.e. when all these generated columns are published.
     *
     * XXX We could optimize it by first checking whether any of the
     * publications have a row filter or column list for this relation, or if
     * the relation contains a generated column. If none of these exist and
     * the relation has replica identity then we can avoid building the
     * descriptor but as this happens only one time it doesn't seem worth the
     * additional complexity.
     */
    RelationBuildPublicationDesc(rel, &raw mut pubdesc);
    if cmd == CMD_UPDATE && !pubdesc.rf_valid_for_update {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!("cannot update table \"%s\"", RelationGetRelationName(rel)),
            errdetail!(
                "Column used in the publication WHERE expression is not part of the replica identity."
            )
        );
    } else if cmd == CMD_UPDATE && !pubdesc.cols_valid_for_update {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!("cannot update table \"%s\"", RelationGetRelationName(rel)),
            errdetail!("Column list used by the publication does not cover the replica identity.")
        );
    } else if cmd == CMD_UPDATE && !pubdesc.gencols_valid_for_update {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!("cannot update table \"%s\"", RelationGetRelationName(rel)),
            errdetail!("Replica identity must not contain unpublished generated columns.")
        );
    } else if cmd == CMD_DELETE && !pubdesc.rf_valid_for_delete {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!(
                "cannot delete from table \"%s\"",
                RelationGetRelationName(rel)
            ),
            errdetail!(
                "Column used in the publication WHERE expression is not part of the replica identity."
            )
        );
    } else if cmd == CMD_DELETE && !pubdesc.cols_valid_for_delete {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!(
                "cannot delete from table \"%s\"",
                RelationGetRelationName(rel)
            ),
            errdetail!("Column list used by the publication does not cover the replica identity.")
        );
    } else if cmd == CMD_DELETE && !pubdesc.gencols_valid_for_delete {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!(
                "cannot delete from table \"%s\"",
                RelationGetRelationName(rel)
            ),
            errdetail!("Replica identity must not contain unpublished generated columns.")
        );
    }

    /* If relation has replica identity we are always good. */
    if OidIsValid(RelationGetReplicaIndex(rel)) {
        return;
    }

    /* REPLICA IDENTITY FULL is also good for UPDATE/DELETE. */
    if (*(*rel).rd_rel).relreplident == REPLICA_IDENTITY_FULL as c_char {
        return;
    }

    /*
     * This is UPDATE/DELETE and there is no replica identity.
     *
     * Check if the table publishes UPDATES or DELETES.
     */
    if cmd == CMD_UPDATE && pubdesc.pubactions.pubupdate {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot update table \"%s\" because it does not have a replica identity and publishes updates",
                RelationGetRelationName(rel)
            ),
            errhint!("To enable updating the table, set REPLICA IDENTITY using ALTER TABLE.")
        );
    } else if cmd == CMD_DELETE && pubdesc.pubactions.pubdelete {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot delete from table \"%s\" because it does not have a replica identity and publishes deletes",
                RelationGetRelationName(rel)
            ),
            errhint!("To enable deleting from the table, set REPLICA IDENTITY using ALTER TABLE.")
        );
    }
}

/*
 * Check that the local relation can be used as a logical replication target,
 * and that its relkind aligns with the relkind of the relation on the
 * publisher.
 *
 * The nspname and relname are only needed for error reporting.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckSubscriptionTargetRel(
    relid: Oid,
    remoterelkind: c_char,
    nspname: *const c_char,
    relname: *const c_char,
) {
    pg_func!(CheckSubscriptionTargetRel);
    let localrelkind: c_char = get_rel_relkind(relid);

    if localrelkind != RELKIND_RELATION as c_char
        && localrelkind != RELKIND_PARTITIONED_TABLE as c_char
        && localrelkind != RELKIND_SEQUENCE as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "cannot use relation \"%s.%s\" as logical replication target",
                nspname,
                relname
            ),
            errdetail_relkind_not_supported(localrelkind)
        );
    }

    /*
     * Some relations must never be written by an apply worker.  System
     * catalogs hold data that the server maintains for itself, and a
     * temporary relation belongs to the session that created it.  A
     * PostgreSQL publisher refuses to publish any of them, but the target
     * relation is named by the publisher, which doesn't have to be a
     * PostgreSQL server, so we can't rely on that.
     */
    if IsCatalogRelationOid(relid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "cannot use relation \"%s.%s\" as logical replication target",
                nspname,
                relname
            ),
            errdetail!("This operation is not supported for system tables.")
        );
    }

    /*
     * Reject temporary relations.  Accessing a temporary relation of another
     * session is rejected when its buffers are read, but that is much later
     * than here, after we have already looked at its metadata.
     */
    if get_rel_persistence(relid) == RELPERSISTENCE_TEMP as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "cannot use relation \"%s.%s\" as logical replication target",
                nspname,
                relname
            ),
            errdetail!("This operation is not supported for temporary tables.")
        );
    }

    /*
     * Allow RELKIND_RELATION and RELKIND_PARTITIONED_TABLE to be treated
     * interchangeably, but ensure that sequences (RELKIND_SEQUENCE) match
     * exactly on both publisher and subscriber.
     */
    if (localrelkind == RELKIND_SEQUENCE as c_char && remoterelkind != RELKIND_SEQUENCE as c_char)
        || (localrelkind != RELKIND_SEQUENCE as c_char
            && remoterelkind == RELKIND_SEQUENCE as c_char)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            /* translator: 3rd and 4th %s are "sequence" or "table" */
            errmsg!(
                "relation \"%s.%s\" type mismatch: source \"%s\", target \"%s\"",
                nspname,
                relname,
                if remoterelkind == RELKIND_SEQUENCE as c_char {
                    c"sequence".as_ptr()
                } else {
                    c"table".as_ptr()
                },
                if localrelkind == RELKIND_SEQUENCE as c_char {
                    c"sequence".as_ptr()
                } else {
                    c"table".as_ptr()
                }
            )
        );
    }
}
