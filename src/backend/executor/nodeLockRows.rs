/*-------------------------------------------------------------------------
 *
 * nodeLockRows.rs
 *	  Routines to handle FOR UPDATE/FOR SHARE row locking
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeLockRows.rs
 *
 * Ported from nodeLockRows.c.
 *
 *-------------------------------------------------------------------------
 */
/*
 * INTERFACE ROUTINES
 *		ExecLockRows		- fetch locked rows
 *		ExecInitLockRows	- initialize node and subnodes..
 *		ExecEndLockRows		- shutdown node and subnodes
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_void};
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ExecInitLockRows(_, _, _));
pg_check_decl!(ExecEndLockRows(_));
pg_check_decl!(ExecReScanLockRows(_));

/* ----------------------------------------------------------------
 *		ExecLockRows
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn ExecLockRows(pstate: *mut PlanState) -> *mut TupleTableSlot /* return: a tuple or NULL */
{
    pg_func!(ExecLockRows);
    let node: *mut LockRowsState = castNode::<LockRowsState, _>(T_LockRowsState, pstate);
    let mut slot: *mut TupleTableSlot;
    let estate: *mut EState;
    let outerPlan: *mut PlanState;
    let mut epq_needed: bool;
    let mut lc: *mut ListCell;

    CHECK_FOR_INTERRUPTS();

    /*
     * get information from the node
     */
    estate = (*node).ps.state;
    outerPlan = outerPlanState(node);

    /*
     * Get next tuple from subplan, if any.
     */
    'lnext: loop {
        slot = ExecProcNode(outerPlan);

        if TupIsNull(slot) {
            /* Release any resources held by EPQ mechanism before exiting */
            EvalPlanQualEnd(&raw mut (*node).lr_epqstate);
            return null_mut();
        }

        /* We don't need EvalPlanQual unless we get updated tuple version(s) */
        epq_needed = false;

        /*
         * Attempt to lock the source tuple(s).  (Note we only have locking
         * rowmarks in lr_arowMarks.)
         */
        foreach!(lc, (*node).lr_arowMarks, {
            let aerm: *mut ExecAuxRowMark = *lfirst(lc) as *mut ExecAuxRowMark;
            let erm: *mut ExecRowMark = (*aerm).rowmark;
            let mut datum: Datum;
            let mut isNull: bool = false; /* uninitialized in the C */
            let mut tid: ItemPointerData;
            let mut tmfd = MaybeUninit::<TM_FailureData>::uninit();
            let lockmode: LockTupleMode;
            let mut lockflags: c_int = 0;
            let test: TM_Result;
            let markSlot: *mut TupleTableSlot;

            /* clear any leftover test tuple for this rel */
            markSlot = EvalPlanQualSlot(&raw mut (*node).lr_epqstate, (*erm).relation, (*erm).rti);
            ExecClearTuple(markSlot);

            /* if child rel, must check whether it produced this row */
            if (*erm).rti != (*erm).prti {
                let tableoid: Oid;

                datum = ExecGetJunkAttribute(slot, (*aerm).toidAttNo, &raw mut isNull);
                /* shouldn't ever get a null result... */
                if isNull {
                    elog!(ERROR, "tableoid is NULL");
                }
                tableoid = DatumGetObjectId(datum);

                Assert!(OidIsValid((*erm).relid));
                if tableoid != (*erm).relid {
                    /* this child is inactive right now */
                    (*erm).ermActive = false;
                    ItemPointerSetInvalid(&raw mut (*erm).curCtid);
                    continue;
                }
            }
            (*erm).ermActive = true;

            /* fetch the tuple's ctid */
            datum = ExecGetJunkAttribute(slot, (*aerm).ctidAttNo, &raw mut isNull);
            /* shouldn't ever get a null result... */
            if isNull {
                elog!(ERROR, "ctid is NULL");
            }

            /* requests for foreign tables must be passed to their FDW */
            if (*(*(*erm).relation).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
                let fdwroutine: *mut FdwRoutine;
                let mut updated: bool = false;

                fdwroutine = GetFdwRoutineForRelation((*erm).relation, false);
                /* this should have been checked already, but let's be safe */
                if (*fdwroutine).RefetchForeignRow.is_none() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "cannot lock rows in foreign table \"%s\"",
                            RelationGetRelationName((*erm).relation)
                        )
                    );
                }

                (*fdwroutine).RefetchForeignRow.unwrap_unchecked()(
                    estate,
                    erm,
                    datum,
                    markSlot,
                    &raw mut updated,
                );
                if TupIsNull(markSlot) {
                    /* couldn't get the lock, so skip this row */
                    continue 'lnext;
                }

                /*
                 * if FDW says tuple was updated before getting locked, we need to
                 * perform EPQ testing to see if quals are still satisfied
                 */
                if updated {
                    epq_needed = true;
                }

                continue;
            }

            /* okay, try to lock (and fetch) the tuple */
            tid = *(DatumGetPointer(datum) as ItemPointer);
            match (*erm).markType {
                ROW_MARK_EXCLUSIVE => {
                    lockmode = LockTupleExclusive;
                }
                ROW_MARK_NOKEYEXCLUSIVE => {
                    lockmode = LockTupleNoKeyExclusive;
                }
                ROW_MARK_SHARE => {
                    lockmode = LockTupleShare;
                }
                ROW_MARK_KEYSHARE => {
                    lockmode = LockTupleKeyShare;
                }
                _ => {
                    elog!(ERROR, "unsupported rowmark type");
                    /* lockmode = LockTupleNoKeyExclusive; keep compiler quiet */
                }
            }

            lockflags = TUPLE_LOCK_FLAG_LOCK_UPDATE_IN_PROGRESS;
            if !IsolationUsesXactSnapshot() {
                lockflags |= TUPLE_LOCK_FLAG_FIND_LAST_VERSION;
            }

            test = table_tuple_lock(
                (*erm).relation,
                &raw mut tid,
                (*estate).es_snapshot,
                markSlot,
                (*estate).es_output_cid,
                lockmode,
                (*erm).waitPolicy,
                lockflags as uint8,
                tmfd.as_mut_ptr(),
            );

            match test {
                TM_WouldBlock => {
                    /* couldn't lock tuple in SKIP LOCKED mode */
                    continue 'lnext;
                }

                TM_SelfModified => {
                    /*
                     * The target tuple was already updated or deleted by the
                     * current command, or by a later command in the current
                     * transaction.  We *must* ignore the tuple in the former
                     * case, so as to avoid the "Halloween problem" of repeated
                     * update attempts.  In the latter case it might be sensible
                     * to fetch the updated tuple instead, but doing so would
                     * require changing heap_update and heap_delete to not
                     * complain about updating "invisible" tuples, which seems
                     * pretty scary (table_tuple_lock will not complain, but few
                     * callers expect TM_Invisible, and we're not one of them). So
                     * for now, treat the tuple as deleted and do not process.
                     */
                    continue 'lnext;
                }

                TM_Ok => {
                    /*
                     * Got the lock successfully, the locked tuple saved in
                     * markSlot for, if needed, EvalPlanQual testing below.
                     */
                    if (*tmfd.as_ptr()).traversed {
                        epq_needed = true;
                    }
                }

                TM_Updated => {
                    if IsolationUsesXactSnapshot() {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_T_R_SERIALIZATION_FAILURE),
                            errmsg!("could not serialize access due to concurrent update")
                        );
                    }
                    elog!(ERROR, "unexpected table_tuple_lock status: %u", test);
                }

                TM_Deleted => {
                    if IsolationUsesXactSnapshot() {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_T_R_SERIALIZATION_FAILURE),
                            errmsg!("could not serialize access due to concurrent delete")
                        );
                    }
                    /* tuple was deleted so don't return it */
                    continue 'lnext;
                }

                TM_Invisible => {
                    elog!(ERROR, "attempted to lock invisible tuple");
                }

                _ => {
                    elog!(ERROR, "unrecognized table_tuple_lock status: %u", test);
                }
            }

            /* Remember locked tuple's TID for EPQ testing and WHERE CURRENT OF */
            (*erm).curCtid = tid;
        });

        /*
         * If we need to do EvalPlanQual testing, do so.
         */
        if epq_needed {
            /* Initialize EPQ machinery */
            EvalPlanQualBegin(&raw mut (*node).lr_epqstate);

            /*
             * To fetch non-locked source rows the EPQ logic needs to access junk
             * columns from the tuple being tested.
             */
            EvalPlanQualSetSlot(&raw mut (*node).lr_epqstate, slot);

            /*
             * And finally we can re-evaluate the tuple.
             */
            slot = EvalPlanQualNext(&raw mut (*node).lr_epqstate);
            if TupIsNull(slot) {
                /* Updated tuple fails qual, so ignore it and go on */
                continue 'lnext;
            }
        }

        /* Got all locks, so return the current tuple */
        return slot;
    }
}

/* ----------------------------------------------------------------
 *		ExecInitLockRows
 *
 *		This initializes the LockRows node state structures and
 *		the node's subplan.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitLockRows(
    node: *mut LockRows,
    estate: *mut EState,
    eflags: c_int,
) -> *mut LockRowsState {
    let lrstate: *mut LockRowsState;
    let outerPlan: *mut Plan = pg_sys::outerPlan(node);
    let mut epq_arowmarks: *mut List;
    let mut lc: *mut ListCell;

    /* check for unsupported flags */
    Assert!((eflags & EXEC_FLAG_MARK) == 0);

    /*
     * create state structure
     */
    lrstate = makeNode::<LockRowsState>(T_LockRowsState);
    (*lrstate).ps.plan = node as *mut Plan;
    (*lrstate).ps.state = estate;
    (*lrstate).ps.ExecProcNode = Some(ExecLockRows);

    /*
     * Miscellaneous initialization
     *
     * LockRows nodes never call ExecQual or ExecProject, therefore no
     * ExprContext is needed.
     */

    /*
     * Initialize result type.
     */
    ExecInitResultTypeTL(&raw mut (*lrstate).ps);

    /*
     * then initialize outer plan
     */
    /* outerPlanState(lrstate) = ... */
    (*lrstate).ps.lefttree = ExecInitNode(outerPlan, estate, eflags);

    /* node returns unmodified slots from the outer plan */
    (*lrstate).ps.resultopsset = true;
    (*lrstate).ps.resultops = ExecGetResultSlotOps(
        outerPlanState(lrstate),
        &raw mut (*lrstate).ps.resultopsfixed,
    );

    /*
     * LockRows nodes do no projections, so initialize projection info for
     * this node appropriately
     */
    (*lrstate).ps.ps_ProjInfo = null_mut();

    /*
     * Locate the ExecRowMark(s) that this node is responsible for, and
     * construct ExecAuxRowMarks for them.  (InitPlan should already have
     * built the global list of ExecRowMarks.)
     */
    (*lrstate).lr_arowMarks = NIL;
    epq_arowmarks = NIL;
    foreach!(lc, (*node).rowMarks, {
        let rc: *mut PlanRowMark = lfirst_node::<PlanRowMark>(T_PlanRowMark, lc);
        let rte: *mut RangeTblEntry = exec_rt_fetch((*rc).rti, estate);
        let erm: *mut ExecRowMark;
        let aerm: *mut ExecAuxRowMark;

        /* ignore "parent" rowmarks; they are irrelevant at runtime */
        if (*rc).isParent {
            continue;
        }

        /*
         * Also ignore rowmarks belonging to child tables that have been
         * pruned in ExecDoInitialPruning().
         */
        if (*rte).rtekind == RTE_RELATION
            && !bms_is_member((*rc).rti as c_int, (*estate).es_unpruned_relids)
        {
            continue;
        }

        /* find ExecRowMark and build ExecAuxRowMark */
        erm = ExecFindRowMark(estate, (*rc).rti, false);
        aerm = ExecBuildAuxRowMark(erm, (*outerPlan).targetlist);

        /*
         * Only locking rowmarks go into our own list.  Non-locking marks are
         * passed off to the EvalPlanQual machinery.  This is because we don't
         * want to bother fetching non-locked rows unless we actually have to
         * do an EPQ recheck.
         */
        if RowMarkRequiresRowShareLock((*erm).markType) {
            (*lrstate).lr_arowMarks = lappend((*lrstate).lr_arowMarks, aerm as *mut c_void);
        } else {
            epq_arowmarks = lappend(epq_arowmarks, aerm as *mut c_void);
        }
    });

    /* Now we have the info needed to set up EPQ state */
    EvalPlanQualInit(
        &raw mut (*lrstate).lr_epqstate,
        estate,
        outerPlan,
        epq_arowmarks,
        (*node).epqParam,
        NIL,
    );

    lrstate
}

/* ----------------------------------------------------------------
 *		ExecEndLockRows
 *
 *		This shuts down the subplan and frees resources allocated
 *		to this node.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndLockRows(node: *mut LockRowsState) {
    /* We may have shut down EPQ already, but no harm in another call */
    EvalPlanQualEnd(&raw mut (*node).lr_epqstate);
    ExecEndNode(outerPlanState(node));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanLockRows(node: *mut LockRowsState) {
    let outerPlan: *mut PlanState = outerPlanState(node);

    /*
     * if chgParam of subnode is not null then plan will be re-scanned by
     * first ExecProcNode.
     */
    if (*outerPlan).chgParam.is_null() {
        ExecReScan(outerPlan);
    }
}
