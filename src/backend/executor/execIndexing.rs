/*-------------------------------------------------------------------------
 *
 * execIndexing.c
 *	  routines for inserting index tuples and enforcing unique and
 *	  exclusion constraints.
 *
 * ExecInsertIndexTuples() is the main entry point.  It's called after
 * inserting a tuple to the heap, and it inserts corresponding index tuples
 * into all indexes.  At the same time, it enforces any unique and
 * exclusion constraints:
 *
 * Unique Indexes
 * --------------
 *
 * Enforcing a unique constraint is straightforward.  When the index AM
 * inserts the tuple to the index, it also checks that there are no
 * conflicting tuples in the index already.  It does so atomically, so that
 * even if two backends try to insert the same key concurrently, only one
 * of them will succeed.  All the logic to ensure atomicity, and to wait
 * for in-progress transactions to finish, is handled by the index AM.
 *
 * If a unique constraint is deferred, we request the index AM to not
 * throw an error if a conflict is found.  Instead, we make note that there
 * was a conflict and return the list of indexes with conflicts to the
 * caller.  The caller must re-check them later, by calling index_insert()
 * with the UNIQUE_CHECK_EXISTING option.
 *
 * Exclusion Constraints
 * ---------------------
 *
 * Exclusion constraints are different from unique indexes in that when the
 * tuple is inserted to the index, the index AM does not check for
 * duplicate keys at the same time.  After the insertion, we perform a
 * separate scan on the index to check for conflicting tuples, and if one
 * is found, we throw an error and the transaction is aborted.  If the
 * conflicting tuple's inserter or deleter is in-progress, we wait for it
 * to finish first.
 *
 * There is a chance of deadlock, if two backends insert a tuple at the
 * same time, and then perform the scan to check for conflicts.  They will
 * find each other's tuple, and both try to wait for each other.  The
 * deadlock detector will detect that, and abort one of the transactions.
 * That's fairly harmless, as one of them was bound to abort with a
 * "duplicate key error" anyway, although you get a different error
 * message.
 *
 * If an exclusion constraint is deferred, we still perform the conflict
 * checking scan immediately after inserting the index tuple.  But instead
 * of throwing an error if a conflict is found, we return that information
 * to the caller.  The caller must re-check them later by calling
 * check_exclusion_constraint().
 *
 * Speculative insertion
 * ---------------------
 *
 * Speculative insertion is a two-phase mechanism used to implement
 * INSERT ... ON CONFLICT.  The tuple is first inserted into the heap
 * and the indexes are updated as usual, but if a constraint is violated,
 * we can still back out of the insertion without aborting the whole
 * transaction.  In an INSERT ... ON CONFLICT statement, if a conflict is
 * detected, the inserted tuple is backed out and the ON CONFLICT action is
 * executed instead.
 *
 * Insertion to a unique index works as usual: the index AM checks for
 * duplicate keys atomically with the insertion.  But instead of throwing
 * an error on a conflict, the speculatively inserted heap tuple is backed
 * out.
 *
 * Exclusion constraints are slightly more complicated.  As mentioned
 * earlier, there is a risk of deadlock when two backends insert the same
 * key concurrently.  That was not a problem for regular insertions, when
 * one of the transactions has to be aborted anyway, but with a speculative
 * insertion we cannot let a deadlock happen, because we only want to back
 * out the speculatively inserted tuple on conflict, not abort the whole
 * transaction.
 *
 * When a backend detects that the speculative insertion conflicts with
 * another in-progress tuple, it has two options:
 *
 * 1. back out the speculatively inserted tuple, then wait for the other
 *	  transaction, and retry. Or,
 * 2. wait for the other transaction, with the speculatively inserted tuple
 *	  still in place.
 *
 * If two backends insert at the same time, and both try to wait for each
 * other, they will deadlock.  So option 2 is not acceptable.  Option 1
 * avoids the deadlock, but it is prone to a livelock instead.  Both
 * transactions will wake up immediately as the other transaction backs
 * out.  Then they both retry, and conflict with each other again, lather,
 * rinse, repeat.
 *
 * To avoid the livelock, one of the backends must back out first, and then
 * wait, while the other one waits without backing out.  It doesn't matter
 * which one backs out, so we employ an arbitrary rule that the transaction
 * with the higher XID backs out.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/execIndexing.rs
 *
 * Ported from execIndexing.c.
 *
 *-------------------------------------------------------------------------
 */

#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_uint};
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ExecOpenIndices(_, _));
pg_check_decl!(ExecCloseIndices(_));
pg_check_decl!(ExecInsertIndexTuples(_, _, _, _, _, _));
pg_check_decl!(ExecCheckIndexConstraints(_, _, _, _, _, _));
pg_check_decl!(check_exclusion_constraint(_, _, _, _, _, _, _, _));

/* waitMode argument to check_exclusion_or_unique_constraint() */
type CEOUC_WAIT_MODE = c_uint;
const CEOUC_WAIT: CEOUC_WAIT_MODE = 0;
const CEOUC_NOWAIT: CEOUC_WAIT_MODE = 1;
const CEOUC_LIVELOCK_PREVENTING_WAIT: CEOUC_WAIT_MODE = 2;

/* ----------------------------------------------------------------
 *		ExecOpenIndices
 *
 *		Find the indices associated with a result relation, open them,
 *		and save information about them in the result ResultRelInfo.
 *
 *		At entry, caller has already opened and locked
 *		resultRelInfo->ri_RelationDesc.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecOpenIndices(resultRelInfo: *mut ResultRelInfo, speculative: bool) {
    let resultRelation: Relation = (*resultRelInfo).ri_RelationDesc;
    let indexoidlist: *mut List;
    let mut l: *mut ListCell;
    let len: c_int;
    let mut i: c_int;
    let relationDescs: RelationPtr;
    let indexInfoArray: *mut *mut IndexInfo;

    (*resultRelInfo).ri_NumIndices = 0;

    /* fast path if no indexes */
    if !(*RelationGetForm(resultRelation)).relhasindex {
        return;
    }

    /*
     * Get cached list of index OIDs
     */
    indexoidlist = RelationGetIndexList(resultRelation);
    len = list_length(indexoidlist);
    if len == 0 {
        return;
    }

    /* This Assert will fail if ExecOpenIndices is called twice */
    Assert!((*resultRelInfo).ri_IndexRelationDescs.is_null());

    /*
     * allocate space for result arrays
     */
    relationDescs = palloc_array::<Relation>(len as Size);
    indexInfoArray = palloc_array::<*mut IndexInfo>(len as Size);

    (*resultRelInfo).ri_NumIndices = len;
    (*resultRelInfo).ri_IndexRelationDescs = relationDescs;
    (*resultRelInfo).ri_IndexRelationInfo = indexInfoArray;

    /*
     * For each index, open the index relation and save pg_index info. We
     * acquire RowExclusiveLock, signifying we will update the index.
     *
     * Note: we do this even if the index is not indisready; it's not worth
     * the trouble to optimize for the case where it isn't.
     */
    i = 0;
    foreach!(l, indexoidlist, {
        let indexOid: Oid = lfirst_oid(l);
        let indexDesc: Relation;
        let ii: *mut IndexInfo;

        indexDesc = index_open(indexOid, RowExclusiveLock as LOCKMODE);

        /* extract index key information from the index's pg_index info */
        ii = BuildIndexInfo(indexDesc);

        /*
         * If the indexes are to be used for speculative insertion, add extra
         * information required by unique index entries.
         */
        if speculative && (*ii).ii_Unique && !(*(*indexDesc).rd_index).indisexclusion {
            BuildSpeculativeIndexInfo(indexDesc, ii);
        }

        *relationDescs.add(i as usize) = indexDesc;
        *indexInfoArray.add(i as usize) = ii;
        i += 1;
    });

    list_free(indexoidlist);
}

/* ----------------------------------------------------------------
 *		ExecCloseIndices
 *
 *		Close the index relations stored in resultRelInfo
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCloseIndices(resultRelInfo: *mut ResultRelInfo) {
    let mut i: c_int;
    let numIndices: c_int;
    let indexDescs: RelationPtr;
    let indexInfos: *mut *mut IndexInfo;

    numIndices = (*resultRelInfo).ri_NumIndices;
    indexDescs = (*resultRelInfo).ri_IndexRelationDescs;
    indexInfos = (*resultRelInfo).ri_IndexRelationInfo;

    i = 0;
    while i < numIndices {
        /* This Assert will fail if ExecCloseIndices is called twice */
        Assert!(!(*indexDescs.add(i as usize)).is_null());

        /* Give the index a chance to do some post-insert cleanup */
        index_insert_cleanup(*indexDescs.add(i as usize), *indexInfos.add(i as usize));

        /* Drop lock acquired by ExecOpenIndices */
        index_close(*indexDescs.add(i as usize), RowExclusiveLock as LOCKMODE);

        /* Mark the index as closed */
        *indexDescs.add(i as usize) = null_mut();
        i += 1;
    }

    /*
     * We don't attempt to free the IndexInfo data structures or the arrays,
     * instead assuming that such stuff will be cleaned up automatically in
     * FreeExecutorState.
     */
}

/* ----------------------------------------------------------------
 *		ExecInsertIndexTuples
 *
 *		This routine takes care of inserting index tuples
 *		into all the relations indexing the result relation
 *		when a heap tuple is inserted into the result relation.
 *
 *		When EIIT_IS_UPDATE is set and EIIT_ONLY_SUMMARIZING isn't,
 *		executor is performing an UPDATE that could not use an
 *		optimization like heapam's HOT (in more general terms a
 *		call to table_tuple_update() took place and set
 *		'update_indexes' to TU_All).  Receiving this hint makes
 *		us consider if we should pass down the 'indexUnchanged'
 *		hint in turn.  That's something that we figure out for
 *		each index_insert() call iff EIIT_IS_UPDATE is set.
 *		(When that flag is not set we already know not to pass the
 *		hint to any index.)
 *
 *		If EIIT_ONLY_SUMMARIZING is set, an equivalent optimization to
 *		HOT has been applied and any updated columns are indexed
 *		only by summarizing indexes (or in more general terms a
 *		call to table_tuple_update() took place and set
 *		'update_indexes' to TU_Summarizing). We can (and must)
 *		therefore only update the indexes that have
 *		'amsummarizing' = true.
 *
 *		Unique and exclusion constraints are enforced at the same
 *		time.  This returns a list of index OIDs for any unique or
 *		exclusion constraints that are deferred and that had
 *		potential (unconfirmed) conflicts.  (if EIIT_NO_DUPE_ERROR,
 *		the same is done for non-deferred constraints, but report
 *		if conflict was speculative or deferred conflict to caller)
 *
 *		If 'arbiterIndexes' is nonempty, EIIT_NO_DUPE_ERROR applies only to
 *		those indexes.  NIL means EIIT_NO_DUPE_ERROR applies to all indexes.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInsertIndexTuples(
    resultRelInfo: *mut ResultRelInfo,
    estate: *mut EState,
    flags: uint32,
    slot: *mut TupleTableSlot,
    arbiterIndexes: *mut List,
    specConflict: *mut bool,
) -> *mut List {
    let tupleid: ItemPointer = &raw mut (*slot).tts_tid;
    let mut result: *mut List = NIL;
    let mut i: c_int;
    let numIndices: c_int;
    let relationDescs: RelationPtr;
    let heapRelation: Relation;
    let indexInfoArray: *mut *mut IndexInfo;
    let econtext: *mut ExprContext;
    let mut values: MaybeUninit<[Datum; INDEX_MAX_KEYS as usize]> = MaybeUninit::uninit();
    let mut isnull: MaybeUninit<[bool; INDEX_MAX_KEYS as usize]> = MaybeUninit::uninit();

    Assert!(ItemPointerIsValid(tupleid));

    /*
     * Get information from the result relation info structure.
     */
    numIndices = (*resultRelInfo).ri_NumIndices;
    relationDescs = (*resultRelInfo).ri_IndexRelationDescs;
    indexInfoArray = (*resultRelInfo).ri_IndexRelationInfo;
    heapRelation = (*resultRelInfo).ri_RelationDesc;

    /* Sanity check: slot must belong to the same rel as the resultRelInfo. */
    Assert!((*slot).tts_tableOid == RelationGetRelid(heapRelation));

    /*
     * We will use the EState's per-tuple context for evaluating predicates
     * and index expressions (creating it if it's not already there).
     */
    econtext = GetPerTupleExprContext(estate);

    /* Arrange for econtext's scan tuple to be the tuple under test */
    (*econtext).ecxt_scantuple = slot;

    /*
     * for each index, form and insert the index tuple
     */
    i = 0;
    while i < numIndices {
        let indexRelation: Relation = *relationDescs.add(i as usize);
        let indexInfo: *mut IndexInfo;
        let applyNoDupErr: bool;
        let checkUnique: IndexUniqueCheck;
        let indexUnchanged: bool;
        let mut satisfiesConstraint: bool;

        if indexRelation.is_null() {
            i += 1;
            continue;
        }

        indexInfo = *indexInfoArray.add(i as usize);

        /* If the index is marked as read-only, ignore it */
        if !(*indexInfo).ii_ReadyForInserts {
            i += 1;
            continue;
        }

        /*
         * Skip processing of non-summarizing indexes if we only update
         * summarizing indexes
         */
        if (flags & EIIT_ONLY_SUMMARIZING as uint32) != 0 && !(*indexInfo).ii_Summarizing {
            i += 1;
            continue;
        }

        /* Check for partial index */
        if (*indexInfo).ii_Predicate != NIL {
            let mut predicate: *mut ExprState;

            /*
             * If predicate state not set up yet, create it (in the estate's
             * per-query context)
             */
            predicate = (*indexInfo).ii_PredicateState;
            if predicate.is_null() {
                predicate = ExecPrepareQual((*indexInfo).ii_Predicate, estate);
                (*indexInfo).ii_PredicateState = predicate;
            }

            /* Skip this index-update if the predicate isn't satisfied */
            if !ExecQual(predicate, econtext) {
                i += 1;
                continue;
            }
        }

        /*
         * FormIndexDatum fills in its values and isnull parameters with the
         * appropriate values for the column(s) of the index.
         */
        FormIndexDatum(
            indexInfo,
            slot,
            estate,
            values.as_mut_ptr() as *mut Datum,
            isnull.as_mut_ptr() as *mut bool,
        );

        /* Check whether to apply noDupErr to this index */
        applyNoDupErr = (flags & EIIT_NO_DUPE_ERROR as uint32) != 0
            && (arbiterIndexes == NIL
                || list_member_oid(arbiterIndexes, (*(*indexRelation).rd_index).indexrelid));

        /*
         * The index AM does the actual insertion, plus uniqueness checking.
         *
         * For an immediate-mode unique index, we just tell the index AM to
         * throw error if not unique.
         *
         * For a deferrable unique index, we tell the index AM to just detect
         * possible non-uniqueness, and we add the index OID to the result
         * list if further checking is needed.
         *
         * For a speculative insertion (used by INSERT ... ON CONFLICT), do
         * the same as for a deferrable unique index.
         */
        if !(*(*indexRelation).rd_index).indisunique {
            checkUnique = UNIQUE_CHECK_NO;
        } else if applyNoDupErr {
            checkUnique = UNIQUE_CHECK_PARTIAL;
        } else if (*(*indexRelation).rd_index).indimmediate {
            checkUnique = UNIQUE_CHECK_YES;
        } else {
            checkUnique = UNIQUE_CHECK_PARTIAL;
        }

        /*
         * There's definitely going to be an index_insert() call for this
         * index.  If we're being called as part of an UPDATE statement,
         * consider if the 'indexUnchanged' = true hint should be passed.
         */
        indexUnchanged = (flags & EIIT_IS_UPDATE as uint32) != 0
            && index_unchanged_by_update(resultRelInfo, estate, indexInfo, indexRelation);

        satisfiesConstraint = index_insert(
            indexRelation,                     /* index relation */
            values.as_mut_ptr() as *mut Datum, /* array of index Datums */
            isnull.as_mut_ptr() as *mut bool,  /* null flags */
            tupleid,                           /* tid of heap tuple */
            heapRelation,                      /* heap relation */
            checkUnique,                       /* type of uniqueness check to do */
            indexUnchanged,                    /* UPDATE without logical change? */
            indexInfo,                         /* index AM may need this */
        );

        /*
         * If the index has an associated exclusion constraint, check that.
         * This is simpler than the process for uniqueness checks since we
         * always insert first and then check.  If the constraint is deferred,
         * we check now anyway, but don't throw error on violation or wait for
         * a conclusive outcome from a concurrent insertion; instead we'll
         * queue a recheck event.  Similarly, noDupErr callers (speculative
         * inserters) will recheck later, and wait for a conclusive outcome
         * then.
         *
         * An index for an exclusion constraint can't also be UNIQUE (not an
         * essential property, we just don't allow it in the grammar), so no
         * need to preserve the prior state of satisfiesConstraint.
         */
        if !(*indexInfo).ii_ExclusionOps.is_null() {
            let violationOK: bool;
            let waitMode: CEOUC_WAIT_MODE;

            if applyNoDupErr {
                violationOK = true;
                waitMode = CEOUC_LIVELOCK_PREVENTING_WAIT;
            } else if !(*(*indexRelation).rd_index).indimmediate {
                violationOK = true;
                waitMode = CEOUC_NOWAIT;
            } else {
                violationOK = false;
                waitMode = CEOUC_WAIT;
            }

            satisfiesConstraint = check_exclusion_or_unique_constraint(
                heapRelation,
                indexRelation,
                indexInfo,
                tupleid,
                values.as_ptr() as *const Datum,
                isnull.as_ptr() as *const bool,
                estate,
                false,
                waitMode,
                violationOK,
                null_mut(),
            );
        }

        if (checkUnique == UNIQUE_CHECK_PARTIAL || !(*indexInfo).ii_ExclusionOps.is_null())
            && !satisfiesConstraint
        {
            /*
             * The tuple potentially violates the uniqueness or exclusion
             * constraint, so make a note of the index so that we can re-check
             * it later.  Speculative inserters are told if there was a
             * speculative conflict, since that always requires a restart.
             */
            result = lappend_oid(result, RelationGetRelid(indexRelation));
            if (*(*indexRelation).rd_index).indimmediate && !specConflict.is_null() {
                *specConflict = true;
            }
        }
        i += 1;
    }

    result
}

/* ----------------------------------------------------------------
 *		ExecCheckIndexConstraints
 *
 *		This routine checks if a tuple violates any unique or
 *		exclusion constraints.  Returns true if there is no conflict.
 *		Otherwise returns false, and the TID of the conflicting
 *		tuple is returned in *conflictTid.
 *
 *		If 'arbiterIndexes' is given, only those indexes are checked.
 *		NIL means all indexes.
 *
 *		Note that this doesn't lock the values in any way, so it's
 *		possible that a conflicting tuple is inserted immediately
 *		after this returns.  This can be used for either a pre-check
 *		before insertion or a re-check after finding a conflict.
 *
 *		'tupleid' should be the TID of the tuple that has been recently
 *		inserted (or can be invalid if we haven't inserted a new tuple yet).
 *		This tuple will be excluded from conflict checking.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCheckIndexConstraints(
    resultRelInfo: *mut ResultRelInfo,
    slot: *mut TupleTableSlot,
    estate: *mut EState,
    conflictTid: ItemPointer,
    tupleid: *const ItemPointerData,
    arbiterIndexes: *mut List,
) -> bool {
    pg_func!(ExecCheckIndexConstraints);
    let mut i: c_int;
    let numIndices: c_int;
    let relationDescs: RelationPtr;
    let heapRelation: Relation;
    let indexInfoArray: *mut *mut IndexInfo;
    let econtext: *mut ExprContext;
    let mut values: MaybeUninit<[Datum; INDEX_MAX_KEYS as usize]> = MaybeUninit::uninit();
    let mut isnull: MaybeUninit<[bool; INDEX_MAX_KEYS as usize]> = MaybeUninit::uninit();
    let mut invalidItemPtr: MaybeUninit<ItemPointerData> = MaybeUninit::uninit();
    let mut checkedIndex: bool = false;

    ItemPointerSetInvalid(conflictTid);
    ItemPointerSetInvalid(invalidItemPtr.as_mut_ptr());

    /*
     * Get information from the result relation info structure.
     */
    numIndices = (*resultRelInfo).ri_NumIndices;
    relationDescs = (*resultRelInfo).ri_IndexRelationDescs;
    indexInfoArray = (*resultRelInfo).ri_IndexRelationInfo;
    heapRelation = (*resultRelInfo).ri_RelationDesc;

    /*
     * We will use the EState's per-tuple context for evaluating predicates
     * and index expressions (creating it if it's not already there).
     */
    econtext = GetPerTupleExprContext(estate);

    /* Arrange for econtext's scan tuple to be the tuple under test */
    (*econtext).ecxt_scantuple = slot;

    /*
     * For each index, form index tuple and check if it satisfies the
     * constraint.
     */
    i = 0;
    while i < numIndices {
        let indexRelation: Relation = *relationDescs.add(i as usize);
        let indexInfo: *mut IndexInfo;
        let satisfiesConstraint: bool;

        if indexRelation.is_null() {
            i += 1;
            continue;
        }

        indexInfo = *indexInfoArray.add(i as usize);

        if !(*indexInfo).ii_Unique && (*indexInfo).ii_ExclusionOps.is_null() {
            i += 1;
            continue;
        }

        /* If the index is marked as read-only, ignore it */
        if !(*indexInfo).ii_ReadyForInserts {
            i += 1;
            continue;
        }

        /* When specific arbiter indexes requested, only examine them */
        if arbiterIndexes != NIL
            && !list_member_oid(arbiterIndexes, (*(*indexRelation).rd_index).indexrelid)
        {
            i += 1;
            continue;
        }

        if !(*(*indexRelation).rd_index).indimmediate {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "ON CONFLICT does not support deferrable unique constraints/exclusion constraints as arbiters"
                ),
                errtableconstraint(heapRelation, RelationGetRelationName(indexRelation))
            );
        }

        checkedIndex = true;

        /* Check for partial index */
        if (*indexInfo).ii_Predicate != NIL {
            let mut predicate: *mut ExprState;

            /*
             * If predicate state not set up yet, create it (in the estate's
             * per-query context)
             */
            predicate = (*indexInfo).ii_PredicateState;
            if predicate.is_null() {
                predicate = ExecPrepareQual((*indexInfo).ii_Predicate, estate);
                (*indexInfo).ii_PredicateState = predicate;
            }

            /* Skip this index-update if the predicate isn't satisfied */
            if !ExecQual(predicate, econtext) {
                i += 1;
                continue;
            }
        }

        /*
         * FormIndexDatum fills in its values and isnull parameters with the
         * appropriate values for the column(s) of the index.
         */
        FormIndexDatum(
            indexInfo,
            slot,
            estate,
            values.as_mut_ptr() as *mut Datum,
            isnull.as_mut_ptr() as *mut bool,
        );

        satisfiesConstraint = check_exclusion_or_unique_constraint(
            heapRelation,
            indexRelation,
            indexInfo,
            tupleid,
            values.as_ptr() as *const Datum,
            isnull.as_ptr() as *const bool,
            estate,
            false,
            CEOUC_WAIT,
            true,
            conflictTid,
        );
        if !satisfiesConstraint {
            return false;
        }
        i += 1;
    }

    if arbiterIndexes != NIL && !checkedIndex {
        elog!(ERROR, "unexpected failure to find arbiter index");
    }

    true
}

/*
 * Check for violation of an exclusion or unique constraint
 *
 * heap: the table containing the new tuple
 * index: the index supporting the constraint
 * indexInfo: info about the index, including the exclusion properties
 * tupleid: heap TID of the new tuple we have just inserted (invalid if we
 *		haven't inserted a new tuple yet)
 * values, isnull: the *index* column values computed for the new tuple
 * estate: an EState we can do evaluation in
 * newIndex: if true, we are trying to build a new index (this affects
 *		only the wording of error messages)
 * waitMode: whether to wait for concurrent inserters/deleters
 * violationOK: if true, don't throw error for violation
 * conflictTid: if not-NULL, the TID of the conflicting tuple is returned here
 *
 * Returns true if OK, false if actual or potential violation
 *
 * 'waitMode' determines what happens if a conflict is detected with a tuple
 * that was inserted or deleted by a transaction that's still running.
 * CEOUC_WAIT means that we wait for the transaction to commit, before
 * throwing an error or returning.  CEOUC_NOWAIT means that we report the
 * violation immediately; so the violation is only potential, and the caller
 * must recheck sometime later.  This behavior is convenient for deferred
 * exclusion checks; we need not bother queuing a deferred event if there is
 * definitely no conflict at insertion time.
 *
 * CEOUC_LIVELOCK_PREVENTING_WAIT is like CEOUC_NOWAIT, but we will sometimes
 * wait anyway, to prevent livelocking if two transactions try inserting at
 * the same time.  This is used with speculative insertions, for INSERT ON
 * CONFLICT statements. (See notes in file header)
 *
 * If violationOK is true, we just report the potential or actual violation to
 * the caller by returning 'false'.  Otherwise we throw a descriptive error
 * message here.  When violationOK is false, a false result is impossible.
 *
 * Note: The indexam is normally responsible for checking unique constraints,
 * so this normally only needs to be used for exclusion constraints.  But this
 * function is also called when doing a "pre-check" for conflicts on a unique
 * constraint, when doing speculative insertion.  Caller may use the returned
 * conflict TID to take further steps.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn check_exclusion_or_unique_constraint(
    heap: Relation,
    index: Relation,
    indexInfo: *mut IndexInfo,
    tupleid: *const ItemPointerData,
    values: *const Datum,
    isnull: *const bool,
    estate: *mut EState,
    newIndex: bool,
    waitMode: CEOUC_WAIT_MODE,
    violationOK: bool,
    conflictTid: ItemPointer,
) -> bool {
    pg_func!(check_exclusion_or_unique_constraint);
    let constr_procs: *mut Oid;
    let constr_strats: *mut uint16;
    let index_collations: *mut Oid = (*index).rd_indcollation;
    let indnkeyatts: c_int = IndexRelationGetNumberOfKeyAttributes(index) as c_int;
    let mut index_scan: IndexScanDesc;
    let mut scankeys: MaybeUninit<[ScanKeyData; INDEX_MAX_KEYS as usize]> = MaybeUninit::uninit();
    let mut DirtySnapshot: SnapshotData = core::mem::zeroed(); /* uninitialized in the C */
    let mut i: c_int;
    let mut conflict: bool;
    let mut found_self: bool;
    let econtext: *mut ExprContext;
    let existing_slot: *mut TupleTableSlot;
    let save_scantuple: *mut TupleTableSlot;

    if !(*indexInfo).ii_ExclusionOps.is_null() {
        constr_procs = (*indexInfo).ii_ExclusionProcs;
        constr_strats = (*indexInfo).ii_ExclusionStrats;
    } else {
        constr_procs = (*indexInfo).ii_UniqueProcs;
        constr_strats = (*indexInfo).ii_UniqueStrats;
    }

    /*
     * If this is a WITHOUT OVERLAPS constraint, we must also forbid empty
     * ranges/multiranges. This must happen before we look for NULLs below, or
     * a UNIQUE constraint could insert an empty range along with a NULL
     * scalar part.
     */
    if (*indexInfo).ii_WithoutOverlaps {
        /*
         * Look up the type from the heap tuple, but check the Datum from the
         * index tuple.
         */
        let attno: AttrNumber = *(*indexInfo)
            .ii_IndexAttrNumbers
            .as_ptr()
            .offset(indnkeyatts.wrapping_sub(1) as isize);

        if !*isnull.offset(indnkeyatts.wrapping_sub(1) as isize) {
            let tupdesc: TupleDesc = RelationGetDescr(heap);
            let att: Form_pg_attribute = TupleDescAttr(tupdesc, (attno as c_int).wrapping_sub(1));
            let typcache: *mut TypeCacheEntry =
                lookup_type_cache((*att).atttypid, TYPECACHE_DOMAIN_BASE_INFO);
            let typtype: c_char;

            if OidIsValid((*typcache).domainBaseType) {
                typtype = get_typtype((*typcache).domainBaseType);
            } else {
                typtype = (*typcache).typtype;
            }

            ExecWithoutOverlapsNotEmpty(
                heap,
                (*att).attname,
                *values.offset(indnkeyatts.wrapping_sub(1) as isize),
                typtype,
                (*att).atttypid,
            );
        }
    }

    /*
     * If any of the input values are NULL, and the index uses the default
     * nulls-are-distinct mode, the constraint check is assumed to pass (i.e.,
     * we assume the operators are strict).  Otherwise, we interpret the
     * constraint as specifying IS NULL for each column whose input value is
     * NULL.
     */
    if !(*indexInfo).ii_NullsNotDistinct {
        i = 0;
        while i < indnkeyatts {
            if *isnull.add(i as usize) {
                return true;
            }
            i += 1;
        }
    }

    /*
     * Search the tuples that are in the index for any violations, including
     * tuples that aren't visible yet.
     */
    InitDirtySnapshot(&raw mut DirtySnapshot);

    i = 0;
    while i < indnkeyatts {
        ScanKeyEntryInitialize(
            (scankeys.as_mut_ptr() as *mut ScanKeyData).add(i as usize),
            if *isnull.add(i as usize) {
                SK_ISNULL | SK_SEARCHNULL
            } else {
                0
            },
            (i + 1) as AttrNumber,
            *constr_strats.add(i as usize),
            InvalidOid,
            *index_collations.add(i as usize),
            *constr_procs.add(i as usize),
            *values.add(i as usize),
        );
        i += 1;
    }

    /*
     * Need a TupleTableSlot to put existing tuples in.
     *
     * To use FormIndexDatum, we have to make the econtext's scantuple point
     * to this slot.  Be sure to save and restore caller's value for
     * scantuple.
     */
    existing_slot = table_slot_create(heap, null_mut());

    econtext = GetPerTupleExprContext(estate);
    save_scantuple = (*econtext).ecxt_scantuple;
    (*econtext).ecxt_scantuple = existing_slot;

    /*
     * May have to restart scan from this point if a potential conflict is
     * found.
     */
    'retry: loop {
        conflict = false;
        found_self = false;
        index_scan = index_beginscan(
            heap,
            index,
            &raw mut DirtySnapshot,
            null_mut(),
            indnkeyatts,
            0,
            SO_NONE as uint32,
        );
        index_rescan(
            index_scan,
            scankeys.as_mut_ptr() as *mut ScanKeyData,
            indnkeyatts,
            null_mut(),
            0,
        );

        while index_getnext_slot(index_scan, ForwardScanDirection, existing_slot) {
            let xwait: TransactionId;
            let reason_wait: XLTW_Oper;
            let mut existing_values: MaybeUninit<[Datum; INDEX_MAX_KEYS as usize]> =
                MaybeUninit::uninit();
            let mut existing_isnull: MaybeUninit<[bool; INDEX_MAX_KEYS as usize]> =
                MaybeUninit::uninit();
            let error_new: *mut c_char;
            let error_existing: *mut c_char;

            /*
             * Ignore the entry for the tuple we're trying to check.
             */
            if ItemPointerIsValid(tupleid)
                && ItemPointerEquals(tupleid, &raw const (*existing_slot).tts_tid)
            {
                if found_self {
                    /* should not happen */
                    elog!(
                        ERROR,
                        "found self tuple multiple times in index \"%s\"",
                        RelationGetRelationName(index)
                    );
                }
                found_self = true;
                continue;
            }

            /*
             * Extract the index column values and isnull flags from the existing
             * tuple.
             */
            FormIndexDatum(
                indexInfo,
                existing_slot,
                estate,
                existing_values.as_mut_ptr() as *mut Datum,
                existing_isnull.as_mut_ptr() as *mut bool,
            );

            /* If lossy indexscan, must recheck the condition */
            #[allow(clippy::collapsible_if)]
            if (*index_scan).xs_recheck {
                if !index_recheck_constraint(
                    index,
                    constr_procs,
                    existing_values.as_ptr() as *const Datum,
                    existing_isnull.as_ptr() as *const bool,
                    values,
                ) {
                    continue; /* tuple doesn't actually match, so no
                     * conflict */
                }
            }

            /*
             * At this point we have either a conflict or a potential conflict.
             *
             * If an in-progress transaction is affecting the visibility of this
             * tuple, we need to wait for it to complete and then recheck (unless
             * the caller requested not to).  For simplicity we do rechecking by
             * just restarting the whole scan --- this case probably doesn't
             * happen often enough to be worth trying harder, and anyway we don't
             * want to hold any index internal locks while waiting.
             */
            xwait = if TransactionIdIsValid(DirtySnapshot.xmin) {
                DirtySnapshot.xmin
            } else {
                DirtySnapshot.xmax
            };

            if TransactionIdIsValid(xwait)
                && (waitMode == CEOUC_WAIT
                    || (waitMode == CEOUC_LIVELOCK_PREVENTING_WAIT
                        && DirtySnapshot.speculativeToken != 0
                        && TransactionIdPrecedes(GetCurrentTransactionId(), xwait)))
            {
                reason_wait = if !(*indexInfo).ii_ExclusionOps.is_null() {
                    XLTW_RecheckExclusionConstr
                } else {
                    XLTW_InsertIndex
                };
                index_endscan(index_scan);
                if DirtySnapshot.speculativeToken != 0 {
                    SpeculativeInsertionWait(DirtySnapshot.xmin, DirtySnapshot.speculativeToken);
                } else {
                    XactLockTableWait(
                        xwait,
                        heap,
                        &raw const (*existing_slot).tts_tid,
                        reason_wait,
                    );
                }
                continue 'retry;
            }

            /*
             * We have a definite conflict (or a potential one, but the caller
             * didn't want to wait).  Return it to caller, or report it.
             */
            if violationOK {
                conflict = true;
                if !conflictTid.is_null() {
                    *conflictTid = (*existing_slot).tts_tid;

                    /*
                     * The conflicting tuple decides the outcome of INSERT ... ON
                     * CONFLICT, so for SSI purposes it has been read, even when
                     * nothing gets written afterwards.  The dirty snapshot used
                     * by the scan is not an MVCC snapshot, so SSI ignored that
                     * read.  Read the tuple again with the query snapshot to
                     * record it. The result is of no interest here, the caller
                     * checks visibility itself.
                     *
                     * Some callers, such as the logical replication apply worker,
                     * may have not set es_snapshot.  Since such callers are not
                     * executing INSERT ... ON CONFLICT, there is nothing to
                     * record for SSI; skip the read in that case.
                     */
                    if IsolationIsSerializable() && (*estate).es_snapshot != InvalidSnapshot {
                        INJECTION_POINT(
                            c"check-exclusion-or-unique-constraint-conflict".as_ptr(),
                            null_mut(),
                        );
                        let _ = table_tuple_fetch_row_version(
                            heap,
                            conflictTid,
                            (*estate).es_snapshot,
                            existing_slot,
                        );
                    }
                }
                break;
            }

            error_new = BuildIndexValueDescription(index, values, isnull);
            error_existing = BuildIndexValueDescription(
                index,
                existing_values.as_ptr() as *const Datum,
                existing_isnull.as_ptr() as *const bool,
            );
            if newIndex {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_EXCLUSION_VIOLATION),
                    errmsg!(
                        "could not create exclusion constraint \"%s\"",
                        RelationGetRelationName(index)
                    ),
                    if !error_new.is_null() && !error_existing.is_null() {
                        errdetail!("Key %s conflicts with key %s.", error_new, error_existing)
                    } else {
                        errdetail!("Key conflicts exist.")
                    },
                    errtableconstraint(heap, RelationGetRelationName(index))
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_EXCLUSION_VIOLATION),
                    errmsg!(
                        "conflicting key value violates exclusion constraint \"%s\"",
                        RelationGetRelationName(index)
                    ),
                    if !error_new.is_null() && !error_existing.is_null() {
                        errdetail!(
                            "Key %s conflicts with existing key %s.",
                            error_new,
                            error_existing
                        )
                    } else {
                        errdetail!("Key conflicts with existing key.")
                    },
                    errtableconstraint(heap, RelationGetRelationName(index))
                );
            }
        }

        break;
    }

    index_endscan(index_scan);

    /*
     * Ordinarily, at this point the search should have found the originally
     * inserted tuple (if any), unless we exited the loop early because of
     * conflict.  However, it is possible to define exclusion constraints for
     * which that wouldn't be true --- for instance, if the operator is <>. So
     * we no longer complain if found_self is still false.
     */

    (*econtext).ecxt_scantuple = save_scantuple;

    ExecDropSingleTupleTableSlot(existing_slot);

    #[cfg(USE_INJECTION_POINTS)]
    if !conflict {
        INJECTION_POINT(
            c"check-exclusion-or-unique-constraint-no-conflict".as_ptr(),
            null_mut(),
        );
    }

    !conflict
}

/*
 * Check for violation of an exclusion constraint
 *
 * This is a dumbed down version of check_exclusion_or_unique_constraint
 * for external callers. They don't need all the special modes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_exclusion_constraint(
    heap: Relation,
    index: Relation,
    indexInfo: *mut IndexInfo,
    tupleid: *const ItemPointerData,
    values: *const Datum,
    isnull: *const bool,
    estate: *mut EState,
    newIndex: bool,
) {
    let _ = check_exclusion_or_unique_constraint(
        heap,
        index,
        indexInfo,
        tupleid,
        values,
        isnull,
        estate,
        newIndex,
        CEOUC_WAIT,
        false,
        null_mut(),
    );
}

/*
 * Check existing tuple's index values to see if it really matches the
 * exclusion condition against the new_values.  Returns true if conflict.
 */
unsafe fn index_recheck_constraint(
    index: Relation,
    constr_procs: *const Oid,
    existing_values: *const Datum,
    existing_isnull: *const bool,
    new_values: *const Datum,
) -> bool {
    let indnkeyatts: c_int = IndexRelationGetNumberOfKeyAttributes(index) as c_int;
    let mut i: c_int;

    i = 0;
    while i < indnkeyatts {
        /* Assume the exclusion operators are strict */
        if *existing_isnull.add(i as usize) {
            return false;
        }

        if !DatumGetBool(OidFunctionCall2Coll(
            *constr_procs.add(i as usize),
            *(*index).rd_indcollation.add(i as usize),
            *existing_values.add(i as usize),
            *new_values.add(i as usize),
        )) {
            return false;
        }
        i += 1;
    }

    true
}

/*
 * Check if ExecInsertIndexTuples() should pass indexUnchanged hint.
 *
 * When the executor performs an UPDATE that requires a new round of index
 * tuples, determine if we should pass 'indexUnchanged' = true hint for one
 * single index.
 */
unsafe fn index_unchanged_by_update(
    resultRelInfo: *mut ResultRelInfo,
    estate: *mut EState,
    indexInfo: *mut IndexInfo,
    indexRelation: Relation,
) -> bool {
    let updatedCols: *mut Bitmapset;
    let extraUpdatedCols: *mut Bitmapset;
    let allUpdatedCols: *mut Bitmapset;
    let mut hasexpression: bool = false;
    let idxExprs: *mut List;

    /*
     * Check cache first
     */
    if (*indexInfo).ii_CheckedUnchanged {
        return (*indexInfo).ii_IndexUnchanged;
    }
    (*indexInfo).ii_CheckedUnchanged = true;

    /*
     * Check for indexed attribute overlap with updated columns.
     *
     * Only do this for key columns.  A change to a non-key column within an
     * INCLUDE index should not be counted here.  Non-key column values are
     * opaque payload state to the index AM, a little like an extra table TID.
     *
     * Note that row-level BEFORE triggers won't affect our behavior, since
     * they don't affect the updatedCols bitmaps generally.  It doesn't seem
     * worth the trouble of checking which attributes were changed directly.
     */
    updatedCols = ExecGetUpdatedCols(resultRelInfo, estate);
    extraUpdatedCols = ExecGetExtraUpdatedCols(resultRelInfo, estate);
    let mut attr: c_int = 0;
    while attr < (*indexInfo).ii_NumIndexKeyAttrs {
        let keycol: c_int = *(*indexInfo).ii_IndexAttrNumbers.as_ptr().add(attr as usize) as c_int;

        if keycol <= 0 {
            /*
             * Skip expressions for now, but remember to deal with them later
             * on
             */
            hasexpression = true;
            attr += 1;
            continue;
        }

        if bms_is_member(
            keycol.wrapping_sub(FirstLowInvalidHeapAttributeNumber),
            updatedCols,
        ) || bms_is_member(
            keycol.wrapping_sub(FirstLowInvalidHeapAttributeNumber),
            extraUpdatedCols,
        ) {
            /* Changed key column -- don't hint for this index */
            (*indexInfo).ii_IndexUnchanged = false;
            return false;
        }
        attr += 1;
    }

    /*
     * When we get this far and index has no expressions, return true so that
     * index_insert() call will go on to pass 'indexUnchanged' = true hint.
     *
     * The _absence_ of an indexed key attribute that overlaps with updated
     * attributes (in addition to the total absence of indexed expressions)
     * shows that the index as a whole is logically unchanged by UPDATE.
     */
    if !hasexpression {
        (*indexInfo).ii_IndexUnchanged = true;
        return true;
    }

    /*
     * Need to pass only one bms to expression_tree_walker helper function.
     * Avoid allocating memory in common case where there are no extra cols.
     */
    if extraUpdatedCols.is_null() {
        allUpdatedCols = updatedCols;
    } else {
        allUpdatedCols = bms_union(updatedCols, extraUpdatedCols);
    }

    /*
     * We have to work slightly harder in the event of indexed expressions,
     * but the principle is the same as before: try to find columns (Vars,
     * actually) that overlap with known-updated columns.
     *
     * If we find any matching Vars, don't pass hint for index.  Otherwise
     * pass hint.
     */
    idxExprs = RelationGetIndexExpressions(indexRelation);
    hasexpression = index_expression_changed_walker(idxExprs as *mut Node, allUpdatedCols);
    list_free(idxExprs);
    if !extraUpdatedCols.is_null() {
        bms_free(allUpdatedCols);
    }

    if hasexpression {
        (*indexInfo).ii_IndexUnchanged = false;
        return false;
    }

    /*
     * Deliberately don't consider index predicates.  We should even give the
     * hint when result rel's "updated tuple" has no corresponding index
     * tuple, which is possible with a partial index (provided the usual
     * conditions are met).
     */
    (*indexInfo).ii_IndexUnchanged = true;
    true
}

/*
 * Indexed expression helper for index_unchanged_by_update().
 *
 * Returns true when Var that appears within allUpdatedCols located.
 */
unsafe extern "C" fn index_expression_changed_walker(
    node: *mut Node,
    allUpdatedCols: *mut Bitmapset,
) -> bool {
    if node.is_null() {
        return false;
    }

    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;

        if bms_is_member(
            ((*var).varattno as c_int).wrapping_sub(FirstLowInvalidHeapAttributeNumber),
            allUpdatedCols,
        ) {
            /* Var was updated -- indicates that we should not hint */
            return true;
        }

        /* Still haven't found a reason to not pass the hint */
        return false;
    }

    expression_tree_walker(node, index_expression_changed_walker, allUpdatedCols)
}

/*
 * ExecWithoutOverlapsNotEmpty - raise an error if the tuple has an empty
 * range or multirange in the given attribute.
 */
#[allow(unused_variables)]
unsafe fn ExecWithoutOverlapsNotEmpty(
    rel: Relation,
    attname: NameData,
    attval: Datum,
    typtype: c_char,
    atttypid: Oid,
) {
    pg_func!(ExecWithoutOverlapsNotEmpty);
    let isempty: bool;
    let r: *mut RangeType;
    let mr: *mut MultirangeType;

    match typtype {
        t if t == TYPTYPE_RANGE as c_char => {
            r = DatumGetRangeTypeP(attval);
            isempty = RangeIsEmpty(r);
        }
        t if t == TYPTYPE_MULTIRANGE as c_char => {
            mr = DatumGetMultirangeTypeP(attval);
            isempty = MultirangeIsEmpty(mr);
        }
        _ => {
            elog!(
                ERROR,
                "WITHOUT OVERLAPS column \"%s\" is not a range or multirange",
                NameStr(&raw const attname)
            );
        }
    }

    /* Report a CHECK_VIOLATION */
    if isempty {
        ereport!(
            ERROR,
            errcode(ERRCODE_CHECK_VIOLATION),
            errmsg!(
                "empty WITHOUT OVERLAPS value found in column \"%s\" in relation \"%s\"",
                NameStr(&raw const attname),
                RelationGetRelationName(rel)
            )
        );
    }
}
