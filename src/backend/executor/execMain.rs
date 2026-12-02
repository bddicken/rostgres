/*-------------------------------------------------------------------------
 *
 * execMain.rs
 *	  top level executor interface routines
 *
 * INTERFACE ROUTINES
 *	ExecutorStart()
 *	ExecutorRun()
 *	ExecutorFinish()
 *	ExecutorEnd()
 *
 *	These four procedures are the external interface to the executor.
 *	In each case, the query descriptor is required as an argument.
 *
 *	ExecutorStart must be called at the beginning of execution of any
 *	query plan and ExecutorEnd must always be called at the end of
 *	execution of a plan (unless it is aborted due to error).
 *
 *	ExecutorRun accepts direction and count arguments that specify whether
 *	the plan is to be executed forwards, backwards, and for how many tuples.
 *	In some cases ExecutorRun may be called multiple times to process all
 *	the tuples for a plan.  It is also acceptable to stop short of executing
 *	the whole plan (but only if it is a SELECT).
 *
 *	ExecutorFinish must be called after the final ExecutorRun call and
 *	before ExecutorEnd.  This can be omitted only in case of EXPLAIN,
 *	which should also omit ExecutorRun.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/execMain.rs
 *
 * Ported from execMain.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_void};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ExecutorStart(_, _));
pg_check_decl!(standard_ExecutorStart(_, _));
pg_check_decl!(ExecutorRun(_, _, _));
pg_check_decl!(standard_ExecutorRun(_, _, _));
pg_check_decl!(ExecutorFinish(_));
pg_check_decl!(standard_ExecutorFinish(_));
pg_check_decl!(ExecutorEnd(_));
pg_check_decl!(standard_ExecutorEnd(_));
pg_check_decl!(ExecutorRewind(_));
pg_check_decl!(ExecCheckPermissions(_, _, _));
pg_check_decl!(ExecCheckOneRelPerms(_));
pg_check_decl!(CheckValidResultRel(_, _, _, _));
pg_check_decl!(InitResultRelInfo(_, _, _, _, _));
pg_check_decl!(ExecGetTriggerResultRel(_, _, _));
pg_check_decl!(ExecGetAncestorResultRels(_, _));
pg_check_decl!(ExecCloseResultRelations(_));
pg_check_decl!(ExecCloseTrigTargetRelations(_));
pg_check_decl!(ExecCloseRangeTableRelations(_));
pg_check_decl!(ExecPartitionCheck(_, _, _, _));
pg_check_decl!(ExecPartitionCheckEmitError(_, _, _));
pg_check_decl!(ExecConstraints(_, _, _));
pg_check_decl!(ExecRelGenVirtualNotNull(_, _, _, _));
pg_check_decl!(ExecWithCheckOptions(_, _, _, _));
pg_check_decl!(ExecBuildSlotValueDescription(_, _, _, _, _));
pg_check_decl!(ExecUpdateLockMode(_, _));
pg_check_decl!(ExecFindRowMark(_, _, _));
pg_check_decl!(ExecBuildAuxRowMark(_, _));
pg_check_decl!(EvalPlanQual(_, _, _, _));
pg_check_decl!(EvalPlanQualInit(_, _, _, _, _, _));
pg_check_decl!(EvalPlanQualSetPlan(_, _, _));
pg_check_decl!(EvalPlanQualSlot(_, _, _));
pg_check_decl!(EvalPlanQualFetchRowMark(_, _, _));
pg_check_decl!(EvalPlanQualNext(_));
pg_check_decl!(EvalPlanQualBegin(_));
pg_check_decl!(EvalPlanQualEnd(_));

/* Hooks for plugins to get control in ExecutorStart/Run/Finish/End */
#[unsafe(no_mangle)]
pub static mut ExecutorStart_hook: ExecutorStart_hook_type = None;
#[unsafe(no_mangle)]
pub static mut ExecutorRun_hook: ExecutorRun_hook_type = None;
#[unsafe(no_mangle)]
pub static mut ExecutorFinish_hook: ExecutorFinish_hook_type = None;
#[unsafe(no_mangle)]
pub static mut ExecutorEnd_hook: ExecutorEnd_hook_type = None;

/* Hook for plugin to get control in ExecCheckPermissions() */
#[unsafe(no_mangle)]
pub static mut ExecutorCheckPerms_hook: ExecutorCheckPerms_hook_type = None;

/* the hook variables have the types executor/executor.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut ExecutorStart_hook_type; 2] = [
            &raw mut pg_sys::ExecutorStart_hook,
            &raw mut ExecutorStart_hook,
        ];
        let _: [*mut ExecutorRun_hook_type; 2] =
            [&raw mut pg_sys::ExecutorRun_hook, &raw mut ExecutorRun_hook];
        let _: [*mut ExecutorFinish_hook_type; 2] = [
            &raw mut pg_sys::ExecutorFinish_hook,
            &raw mut ExecutorFinish_hook,
        ];
        let _: [*mut ExecutorEnd_hook_type; 2] =
            [&raw mut pg_sys::ExecutorEnd_hook, &raw mut ExecutorEnd_hook];
        let _: [*mut ExecutorCheckPerms_hook_type; 2] = [
            &raw mut pg_sys::ExecutorCheckPerms_hook,
            &raw mut ExecutorCheckPerms_hook,
        ];
    }
};

/* decls for local routines only used within this module */
/* (InitPlan, CheckValidRowMarkRel, ExecPostprocessPlan, ExecEndPlan,
 * ExecutePlan, ExecCheckPermissionsModified, ExecCheckXactReadOnly,
 * EvalPlanQualStart, ReportNotNullViolationError: private functions below) */

/* end of local decls */

/* ----------------------------------------------------------------
 *		ExecutorStart
 *
 *		This routine must be called at the beginning of any execution of any
 *		query plan
 *
 * Takes a QueryDesc previously created by CreateQueryDesc (which is separate
 * only because some places use QueryDescs for utility commands).  The tupDesc
 * field of the QueryDesc is filled in to describe the tuples that will be
 * returned, and the internal fields (estate and planstate) are set up.
 *
 * eflags contains flag bits as described in executor.h.
 *
 * NB: the CurrentMemoryContext when this is called will become the parent
 * of the per-query context used for this Executor invocation.
 *
 * We provide a function hook variable that lets loadable plugins
 * get control when ExecutorStart is called.  Such a plugin would
 * normally call standard_ExecutorStart().
 *
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecutorStart(queryDesc: *mut QueryDesc, eflags: c_int) {
    /*
     * In some cases (e.g. an EXECUTE statement or an execute message with the
     * extended query protocol) the query_id won't be reported, so do it now.
     *
     * Note that it's harmless to report the query_id multiple times, as the
     * call will be ignored if the top level query_id has already been
     * reported.
     */
    pgstat_report_query_id((*(*queryDesc).plannedstmt).queryId, false);

    if (&raw const ExecutorStart_hook).read().is_some() {
        (&raw const ExecutorStart_hook).read().unwrap_unchecked()(queryDesc, eflags);
    } else {
        standard_ExecutorStart(queryDesc, eflags);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn standard_ExecutorStart(queryDesc: *mut QueryDesc, mut eflags: c_int) {
    pg_func!(standard_ExecutorStart);
    let estate: *mut EState;
    let oldcontext: MemoryContext;

    /* sanity checks: queryDesc must not be started already */
    Assert!(!queryDesc.is_null());
    Assert!((*queryDesc).estate.is_null());

    /* caller must ensure the query's snapshot is active */
    Assert!(GetActiveSnapshot() == (*queryDesc).snapshot);

    /*
     * If the transaction is read-only, we need to check if any writes are
     * planned to non-temporary tables.  EXPLAIN is considered read-only.
     *
     * Don't allow writes in parallel mode.  Supporting UPDATE and DELETE
     * would require (a) storing the combo CID hash in shared memory, rather
     * than synchronizing it just once at the start of parallelism, and (b) an
     * alternative to heap_update()'s reliance on xmax for mutual exclusion.
     * INSERT may have no such troubles, but we forbid it to simplify the
     * checks.
     *
     * We have lower-level defenses in CommandCounterIncrement and elsewhere
     * against performing unsafe operations in parallel mode, but this gives a
     * more user-friendly error message.
     */
    if ((&raw const XactReadOnly).read() || IsInParallelMode())
        && (eflags & EXEC_FLAG_EXPLAIN_ONLY) == 0
    {
        ExecCheckXactReadOnly((*queryDesc).plannedstmt);
    }

    /*
     * Build EState, switch into per-query memory context for startup.
     */
    estate = CreateExecutorState();
    (*queryDesc).estate = estate;

    oldcontext = MemoryContextSwitchTo((*estate).es_query_cxt);

    /*
     * Fill in external parameters, if any, from queryDesc; and allocate
     * workspace for internal parameters
     */
    (*estate).es_param_list_info = (*queryDesc).params;

    if (*(*queryDesc).plannedstmt).paramExecTypes != NIL {
        let nParamExec: c_int;

        nParamExec = list_length((*(*queryDesc).plannedstmt).paramExecTypes);
        (*estate).es_param_exec_vals = palloc0_array::<ParamExecData>(nParamExec as Size);
    }

    /* We now require all callers to provide sourceText */
    Assert!(!(*queryDesc).sourceText.is_null());
    (*estate).es_sourceText = (*queryDesc).sourceText;

    /*
     * Fill in the query environment, if any, from queryDesc.
     */
    (*estate).es_queryEnv = (*queryDesc).queryEnv;

    /*
     * If non-read-only query, set the command ID to mark output tuples with
     */
    match (*queryDesc).operation {
        CMD_SELECT => {
            /*
             * SELECT FOR [KEY] UPDATE/SHARE and modifying CTEs need to mark
             * tuples
             */
            if (*(*queryDesc).plannedstmt).rowMarks != NIL
                || (*(*queryDesc).plannedstmt).hasModifyingCTE
            {
                (*estate).es_output_cid = GetCurrentCommandId(true);
            }

            /*
             * A SELECT without modifying CTEs can't possibly queue triggers,
             * so force skip-triggers mode. This is just a marginal efficiency
             * hack, since AfterTriggerBeginQuery/AfterTriggerEndQuery aren't
             * all that expensive, but we might as well do it.
             */
            if !(*(*queryDesc).plannedstmt).hasModifyingCTE {
                eflags |= EXEC_FLAG_SKIP_TRIGGERS;
            }
        }

        CMD_INSERT | CMD_DELETE | CMD_UPDATE | CMD_MERGE => {
            (*estate).es_output_cid = GetCurrentCommandId(true);
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized operation code: %d",
                (*queryDesc).operation as c_int
            );
        }
    }

    /*
     * Copy other important information into the EState
     */
    (*estate).es_snapshot = RegisterSnapshot((*queryDesc).snapshot);
    (*estate).es_crosscheck_snapshot = RegisterSnapshot((*queryDesc).crosscheck_snapshot);
    (*estate).es_top_eflags = eflags;
    (*estate).es_instrument = (*queryDesc).instrument_options;
    (*estate).es_jit_flags = (*(*queryDesc).plannedstmt).jitFlags;

    /*
     * Set up query-level instrumentation if extensions have requested it via
     * query_instr_options. Ensure an extension has not allocated query_instr
     * itself.
     */
    Assert!((*queryDesc).query_instr.is_null());
    if (*queryDesc).query_instr_options != 0 {
        (*queryDesc).query_instr = InstrAlloc((*queryDesc).query_instr_options);
    }

    /*
     * Set up an AFTER-trigger statement context, unless told not to, or
     * unless it's EXPLAIN-only mode (when ExecutorFinish won't be called).
     */
    if (eflags & (EXEC_FLAG_SKIP_TRIGGERS | EXEC_FLAG_EXPLAIN_ONLY)) == 0 {
        AfterTriggerBeginQuery();
    }

    /*
     * Initialize the plan state tree
     */
    InitPlan(queryDesc, eflags);

    MemoryContextSwitchTo(oldcontext);
}

/* ----------------------------------------------------------------
 *		ExecutorRun
 *
 *		This is the main routine of the executor module. It accepts
 *		the query descriptor from the traffic cop and executes the
 *		query plan.
 *
 *		ExecutorStart must have been called already.
 *
 *		If direction is NoMovementScanDirection then nothing is done
 *		except to start up/shut down the destination.  Otherwise,
 *		we retrieve up to 'count' tuples in the specified direction.
 *
 *		Note: count = 0 is interpreted as no portal limit, i.e., run to
 *		completion.  Also note that the count limit is only applied to
 *		retrieved tuples, not for instance to those inserted/updated/deleted
 *		by a ModifyTable plan node.
 *
 *		There is no return value, but output tuples (if any) are sent to
 *		the destination receiver specified in the QueryDesc; and the number
 *		of tuples processed at the top level can be found in
 *		estate->es_processed.  The total number of tuples processed in all
 *		the ExecutorRun calls can be found in estate->es_total_processed.
 *
 *		We provide a function hook variable that lets loadable plugins
 *		get control when ExecutorRun is called.  Such a plugin would
 *		normally call standard_ExecutorRun().
 *
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecutorRun(
    queryDesc: *mut QueryDesc,
    direction: ScanDirection,
    count: uint64,
) {
    if (&raw const ExecutorRun_hook).read().is_some() {
        (&raw const ExecutorRun_hook).read().unwrap_unchecked()(queryDesc, direction, count);
    } else {
        standard_ExecutorRun(queryDesc, direction, count);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn standard_ExecutorRun(
    queryDesc: *mut QueryDesc,
    direction: ScanDirection,
    count: uint64,
) {
    let estate: *mut EState;
    let operation: CmdType;
    let dest: *mut DestReceiver;
    let sendTuples: bool;
    let oldcontext: MemoryContext;

    /* sanity checks */
    Assert!(!queryDesc.is_null());

    estate = (*queryDesc).estate;

    Assert!(!estate.is_null());
    Assert!(((*estate).es_top_eflags & EXEC_FLAG_EXPLAIN_ONLY) == 0);

    /* caller must ensure the query's snapshot is active */
    Assert!(GetActiveSnapshot() == (*estate).es_snapshot);

    /*
     * Switch into per-query memory context
     */
    oldcontext = MemoryContextSwitchTo((*estate).es_query_cxt);

    /* Allow instrumentation of Executor overall runtime */
    if !(*queryDesc).query_instr.is_null() {
        InstrStart((*queryDesc).query_instr);
    }

    /*
     * extract information from the query descriptor and the query feature.
     */
    operation = (*queryDesc).operation;
    dest = (*queryDesc).dest;

    /*
     * startup tuple receiver, if we will be emitting tuples
     */
    (*estate).es_processed = 0;

    sendTuples = operation == CMD_SELECT || (*(*queryDesc).plannedstmt).hasReturning;

    if sendTuples {
        (*dest).rStartup.unwrap_unchecked()(dest, operation as c_int, (*queryDesc).tupDesc);
    }

    /*
     * Run plan, unless direction is NoMovement.
     *
     * Note: pquery.c selects NoMovement if a prior call already reached
     * end-of-data in the user-specified fetch direction.  This is important
     * because various parts of the executor can misbehave if called again
     * after reporting EOF.  For example, heapam.c would actually restart a
     * heapscan and return all its data afresh.  There is also some doubt
     * about whether a parallel plan would operate properly if an additional,
     * necessarily non-parallel execution request occurs after completing a
     * parallel execution.  (That case should work, but it's untested.)
     */
    if !ScanDirectionIsNoMovement(direction) {
        ExecutePlan(queryDesc, operation, sendTuples, count, direction, dest);
    }

    /*
     * Update es_total_processed to keep track of the number of tuples
     * processed across multiple ExecutorRun() calls.
     */
    (*estate).es_total_processed = (*estate)
        .es_total_processed
        .wrapping_add((*estate).es_processed);

    /*
     * shutdown tuple receiver, if we started it
     */
    if sendTuples {
        (*dest).rShutdown.unwrap_unchecked()(dest);
    }

    if !(*queryDesc).query_instr.is_null() {
        InstrStop((*queryDesc).query_instr);
    }

    MemoryContextSwitchTo(oldcontext);
}

/* ----------------------------------------------------------------
 *		ExecutorFinish
 *
 *		This routine must be called after the last ExecutorRun call.
 *		It performs cleanup such as firing AFTER triggers.  It is
 *		separate from ExecutorEnd because EXPLAIN ANALYZE needs to
 *		include these actions in the total runtime.
 *
 *		We provide a function hook variable that lets loadable plugins
 *		get control when ExecutorFinish is called.  Such a plugin would
 *		normally call standard_ExecutorFinish().
 *
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecutorFinish(queryDesc: *mut QueryDesc) {
    if (&raw const ExecutorFinish_hook).read().is_some() {
        (&raw const ExecutorFinish_hook).read().unwrap_unchecked()(queryDesc);
    } else {
        standard_ExecutorFinish(queryDesc);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn standard_ExecutorFinish(queryDesc: *mut QueryDesc) {
    let estate: *mut EState;
    let oldcontext: MemoryContext;

    /* sanity checks */
    Assert!(!queryDesc.is_null());

    estate = (*queryDesc).estate;

    Assert!(!estate.is_null());
    Assert!(((*estate).es_top_eflags & EXEC_FLAG_EXPLAIN_ONLY) == 0);

    /* This should be run once and only once per Executor instance */
    Assert!(!(*estate).es_finished);

    /* Switch into per-query memory context */
    oldcontext = MemoryContextSwitchTo((*estate).es_query_cxt);

    /* Allow instrumentation of Executor overall runtime */
    if !(*queryDesc).query_instr.is_null() {
        InstrStart((*queryDesc).query_instr);
    }

    /* Run ModifyTable nodes to completion */
    ExecPostprocessPlan(estate);

    /* Execute queued AFTER triggers, unless told not to */
    if ((*estate).es_top_eflags & EXEC_FLAG_SKIP_TRIGGERS) == 0 {
        AfterTriggerEndQuery(estate);
    }

    if !(*queryDesc).query_instr.is_null() {
        InstrStop((*queryDesc).query_instr);
    }

    MemoryContextSwitchTo(oldcontext);

    (*estate).es_finished = true;
}

/* ----------------------------------------------------------------
 *		ExecutorEnd
 *
 *		This routine must be called at the end of execution of any
 *		query plan
 *
 *		We provide a function hook variable that lets loadable plugins
 *		get control when ExecutorEnd is called.  Such a plugin would
 *		normally call standard_ExecutorEnd().
 *
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecutorEnd(queryDesc: *mut QueryDesc) {
    if (&raw const ExecutorEnd_hook).read().is_some() {
        (&raw const ExecutorEnd_hook).read().unwrap_unchecked()(queryDesc);
    } else {
        standard_ExecutorEnd(queryDesc);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn standard_ExecutorEnd(queryDesc: *mut QueryDesc) {
    let estate: *mut EState;
    let oldcontext: MemoryContext;

    /* sanity checks */
    Assert!(!queryDesc.is_null());

    estate = (*queryDesc).estate;

    Assert!(!estate.is_null());

    if (*estate).es_parallel_workers_to_launch > 0 {
        pgstat_update_parallel_workers_stats(
            (*estate).es_parallel_workers_to_launch as PgStat_Counter,
            (*estate).es_parallel_workers_launched as PgStat_Counter,
        );
    }

    /*
     * Check that ExecutorFinish was called, unless in EXPLAIN-only mode. This
     * Assert is needed because ExecutorFinish is new as of 9.1, and callers
     * might forget to call it.
     */
    Assert!((*estate).es_finished || ((*estate).es_top_eflags & EXEC_FLAG_EXPLAIN_ONLY) != 0);

    /*
     * Switch into per-query memory context to run ExecEndPlan
     */
    oldcontext = MemoryContextSwitchTo((*estate).es_query_cxt);

    ExecEndPlan((*queryDesc).planstate, estate);

    /* do away with our snapshots */
    UnregisterSnapshot((*estate).es_snapshot);
    UnregisterSnapshot((*estate).es_crosscheck_snapshot);

    /*
     * Must switch out of context before destroying it
     */
    MemoryContextSwitchTo(oldcontext);

    /*
     * Release EState and per-query memory context.  This should release
     * everything the executor has allocated.
     */
    FreeExecutorState(estate);

    /* Reset queryDesc fields that no longer point to anything */
    (*queryDesc).tupDesc = null_mut();
    (*queryDesc).estate = null_mut();
    (*queryDesc).planstate = null_mut();
    (*queryDesc).query_instr = null_mut();
}

/* ----------------------------------------------------------------
 *		ExecutorRewind
 *
 *		This routine may be called on an open queryDesc to rewind it
 *		to the start.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecutorRewind(queryDesc: *mut QueryDesc) {
    let estate: *mut EState;
    let oldcontext: MemoryContext;

    /* sanity checks */
    Assert!(!queryDesc.is_null());

    estate = (*queryDesc).estate;

    Assert!(!estate.is_null());

    /* It's probably not sensible to rescan updating queries */
    Assert!((*queryDesc).operation == CMD_SELECT);

    /*
     * Switch into per-query memory context
     */
    oldcontext = MemoryContextSwitchTo((*estate).es_query_cxt);

    /*
     * rescan plan
     */
    ExecReScan((*queryDesc).planstate);

    MemoryContextSwitchTo(oldcontext);
}

/*
 * ExecCheckPermissions
 *		Check access permissions of relations mentioned in a query
 *
 * Returns true if permissions are adequate.  Otherwise, throws an appropriate
 * error if ereport_on_violation is true, or simply returns false otherwise.
 *
 * Note that this does NOT address row-level security policies (aka: RLS).  If
 * rows will be returned to the user as a result of this permission check
 * passing, then RLS also needs to be consulted (and check_enable_rls()).
 *
 * See rewrite/rowsecurity.c.
 *
 * NB: rangeTable is no longer used by us, but kept around for the hooks that
 * might still want to look at the RTEs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCheckPermissions(
    rangeTable: *mut List,
    rteperminfos: *mut List,
    ereport_on_violation: bool,
) -> bool {
    let mut l: *mut ListCell;
    let mut result: bool = true;

    /* #ifdef USE_ASSERT_CHECKING */
    if ASSERT_CHECKING {
        let mut indexset: *mut Bitmapset = null_mut();

        /* Check that rteperminfos is consistent with rangeTable */
        foreach!(l, rangeTable, {
            let rte: *mut RangeTblEntry = lfirst_node::<RangeTblEntry>(T_RangeTblEntry, l);

            if (*rte).perminfoindex != 0 {
                /* Sanity checks */

                /*
                 * Only relation RTEs and subquery RTEs that were once relation
                 * RTEs (views) have their perminfoindex set.
                 */
                Assert!(
                    (*rte).rtekind == RTE_RELATION
                        || ((*rte).rtekind == RTE_SUBQUERY
                            && (*rte).relkind == RELKIND_VIEW as c_char)
                );

                let _ = getRTEPermissionInfo(rteperminfos, rte);
                /* Many-to-one mapping not allowed */
                Assert!(!bms_is_member((*rte).perminfoindex as c_int, indexset));
                indexset = bms_add_member(indexset, (*rte).perminfoindex as c_int);
            }
        });

        /* All rteperminfos are referenced */
        Assert!(bms_num_members(indexset) == list_length(rteperminfos));
    }
    /* #endif */

    foreach!(l, rteperminfos, {
        let perminfo: *mut RTEPermissionInfo =
            lfirst_node::<RTEPermissionInfo>(T_RTEPermissionInfo, l);

        Assert!(OidIsValid((*perminfo).relid));
        result = ExecCheckOneRelPerms(perminfo);
        if !result {
            if ereport_on_violation {
                aclcheck_error(
                    ACLCHECK_NO_PRIV,
                    get_relkind_objtype(get_rel_relkind((*perminfo).relid)),
                    get_rel_name((*perminfo).relid),
                );
            }
            return false;
        }
    });

    if (&raw const ExecutorCheckPerms_hook).read().is_some() {
        result = (&raw const ExecutorCheckPerms_hook)
            .read()
            .unwrap_unchecked()(rangeTable, rteperminfos, ereport_on_violation);
    }
    result
}

/*
 * ExecCheckOneRelPerms
 *		Check access permissions for a single relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCheckOneRelPerms(perminfo: *mut RTEPermissionInfo) -> bool {
    let requiredPerms: AclMode;
    let relPerms: AclMode;
    let remainingPerms: AclMode;
    let userid: Oid;
    let relOid: Oid = (*perminfo).relid;

    requiredPerms = (*perminfo).requiredPerms;
    Assert!(requiredPerms != 0);

    /*
     * userid to check as: current user unless we have a setuid indication.
     *
     * Note: GetUserId() is presently fast enough that there's no harm in
     * calling it separately for each relation.  If that stops being true, we
     * could call it once in ExecCheckPermissions and pass the userid down
     * from there.  But for now, no need for the extra clutter.
     */
    userid = if OidIsValid((*perminfo).checkAsUser) {
        (*perminfo).checkAsUser
    } else {
        GetUserId()
    };

    /*
     * We must have *all* the requiredPerms bits, but some of the bits can be
     * satisfied from column-level rather than relation-level permissions.
     * First, remove any bits that are satisfied by relation permissions.
     */
    relPerms = pg_class_aclmask(relOid, userid, requiredPerms, ACLMASK_ALL);
    remainingPerms = requiredPerms & !relPerms;
    if remainingPerms != 0 {
        let mut col: c_int = -1;

        /*
         * If we lack any permissions that exist only as relation permissions,
         * we can fail straight away.
         */
        if (remainingPerms & (!(ACL_SELECT | ACL_INSERT | ACL_UPDATE)) as AclMode) != 0 {
            return false;
        }

        /*
         * Check to see if we have the needed privileges at column level.
         *
         * Note: failures just report a table-level error; it would be nicer
         * to report a column-level error if we have some but not all of the
         * column privileges.
         */
        if (remainingPerms & ACL_SELECT as AclMode) != 0 {
            /*
             * When the query doesn't explicitly reference any columns (for
             * example, SELECT COUNT(*) FROM table), allow the query if we
             * have SELECT on any column of the rel, as per SQL spec.
             */
            if bms_is_empty((*perminfo).selectedCols) {
                if pg_attribute_aclcheck_all(relOid, userid, ACL_SELECT as AclMode, ACLMASK_ANY)
                    != ACLCHECK_OK
                {
                    return false;
                }
            }

            loop {
                col = bms_next_member((*perminfo).selectedCols, col);
                if col < 0 {
                    break;
                }
                /* bit #s are offset by FirstLowInvalidHeapAttributeNumber */
                let attno: AttrNumber = (col + FirstLowInvalidHeapAttributeNumber) as AttrNumber;

                if attno as c_int == InvalidAttrNumber {
                    /* Whole-row reference, must have priv on all cols */
                    if pg_attribute_aclcheck_all(relOid, userid, ACL_SELECT as AclMode, ACLMASK_ALL)
                        != ACLCHECK_OK
                    {
                        return false;
                    }
                } else {
                    if pg_attribute_aclcheck(relOid, attno, userid, ACL_SELECT as AclMode)
                        != ACLCHECK_OK
                    {
                        return false;
                    }
                }
            }
        }

        /*
         * Basically the same for the mod columns, for both INSERT and UPDATE
         * privilege as specified by remainingPerms.
         */
        if (remainingPerms & ACL_INSERT as AclMode) != 0
            && !ExecCheckPermissionsModified(
                relOid,
                userid,
                (*perminfo).insertedCols,
                ACL_INSERT as AclMode,
            )
        {
            return false;
        }

        if (remainingPerms & ACL_UPDATE as AclMode) != 0
            && !ExecCheckPermissionsModified(
                relOid,
                userid,
                (*perminfo).updatedCols,
                ACL_UPDATE as AclMode,
            )
        {
            return false;
        }
    }
    true
}

/*
 * ExecCheckPermissionsModified
 *		Check INSERT or UPDATE access permissions for a single relation (these
 *		are processed uniformly).
 */
unsafe fn ExecCheckPermissionsModified(
    relOid: Oid,
    userid: Oid,
    modifiedCols: *mut Bitmapset,
    requiredPerms: AclMode,
) -> bool {
    pg_func!(ExecCheckPermissionsModified);
    let mut col: c_int = -1;

    /*
     * When the query doesn't explicitly update any columns, allow the query
     * if we have permission on any column of the rel.  This is to handle
     * SELECT FOR UPDATE as well as possible corner cases in UPDATE.
     */
    if bms_is_empty(modifiedCols) {
        if pg_attribute_aclcheck_all(relOid, userid, requiredPerms, ACLMASK_ANY) != ACLCHECK_OK {
            return false;
        }
    }

    loop {
        col = bms_next_member(modifiedCols, col);
        if col < 0 {
            break;
        }
        /* bit #s are offset by FirstLowInvalidHeapAttributeNumber */
        let attno: AttrNumber = (col + FirstLowInvalidHeapAttributeNumber) as AttrNumber;

        if attno as c_int == InvalidAttrNumber {
            /* whole-row reference can't happen here */
            elog!(ERROR, "whole-row update is not implemented");
        } else {
            if pg_attribute_aclcheck(relOid, attno, userid, requiredPerms) != ACLCHECK_OK {
                return false;
            }
        }
    }
    true
}

/*
 * Check that the query does not imply any writes to non-temp tables;
 * unless we're in parallel mode, in which case don't even allow writes
 * to temp tables.
 *
 * Note: in a Hot Standby this would need to reject writes to temp
 * tables just as we do in parallel mode; but an HS standby can't have created
 * any temp tables in the first place, so no need to check that.
 */
unsafe fn ExecCheckXactReadOnly(plannedstmt: *mut PlannedStmt) {
    let mut l: *mut ListCell;

    /*
     * Fail if write permissions are requested in parallel mode for table
     * (temp or non-temp), otherwise fail for any non-temp table.
     */
    foreach!(l, (*plannedstmt).permInfos, {
        let perminfo: *mut RTEPermissionInfo =
            lfirst_node::<RTEPermissionInfo>(T_RTEPermissionInfo, l);

        if ((*perminfo).requiredPerms & (!ACL_SELECT) as AclMode) == 0 {
            continue;
        }

        if isTempNamespace(get_rel_namespace((*perminfo).relid)) {
            continue;
        }

        PreventCommandIfReadOnly(CreateCommandName(plannedstmt as *mut Node));
    });

    if (*plannedstmt).commandType != CMD_SELECT || (*plannedstmt).hasModifyingCTE {
        PreventCommandIfParallelMode(CreateCommandName(plannedstmt as *mut Node));
    }
}

/* ----------------------------------------------------------------
 *		InitPlan
 *
 *		Initializes the query plan: open files, allocate storage
 *		and start up the rule manager
 * ----------------------------------------------------------------
 */
unsafe fn InitPlan(queryDesc: *mut QueryDesc, eflags: c_int) {
    pg_func!(InitPlan);
    let operation: CmdType = (*queryDesc).operation;
    let plannedstmt: *mut PlannedStmt = (*queryDesc).plannedstmt;
    let plan: *mut Plan = (*plannedstmt).planTree;
    let rangeTable: *mut List = (*plannedstmt).rtable;
    let estate: *mut EState = (*queryDesc).estate;
    let planstate: *mut PlanState;
    let mut tupType: TupleDesc;
    let mut l: *mut ListCell;
    let mut i: c_int;

    /*
     * Do permissions checks
     */
    ExecCheckPermissions(rangeTable, (*plannedstmt).permInfos, true);

    /*
     * initialize the node's execution state
     */
    ExecInitRangeTable(
        estate,
        rangeTable,
        (*plannedstmt).permInfos,
        bms_copy((*plannedstmt).unprunableRelids),
    );

    (*estate).es_plannedstmt = plannedstmt;
    (*estate).es_part_prune_infos = (*plannedstmt).partPruneInfos;

    /*
     * Perform runtime "initial" pruning to identify which child subplans,
     * corresponding to the children of plan nodes that contain
     * PartitionPruneInfo such as Append, will not be executed. The results,
     * which are bitmapsets of indexes of the child subplans that will be
     * executed, are saved in es_part_prune_results.  These results correspond
     * to each PartitionPruneInfo entry, and the es_part_prune_results list is
     * parallel to es_part_prune_infos.
     */
    ExecDoInitialPruning(estate);

    /*
     * Next, build the ExecRowMark array from the PlanRowMark(s), if any.
     */
    if !(*plannedstmt).rowMarks.is_null() {
        (*estate).es_rowmarks =
            palloc0_array::<*mut ExecRowMark>((*estate).es_range_table_size as Size);
        foreach!(l, (*plannedstmt).rowMarks, {
            let rc: *mut PlanRowMark = *lfirst(l) as *mut PlanRowMark;
            let rte: *mut RangeTblEntry = exec_rt_fetch((*rc).rti, estate);
            let relid: Oid;
            let relation: Relation;
            let erm: *mut ExecRowMark;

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

            /* get relation's OID (will produce InvalidOid if subquery) */
            relid = (*rte).relid;

            /* open relation, if we need to access it for this mark type */
            match (*rc).markType {
                ROW_MARK_EXCLUSIVE
                | ROW_MARK_NOKEYEXCLUSIVE
                | ROW_MARK_SHARE
                | ROW_MARK_KEYSHARE
                | ROW_MARK_REFERENCE => {
                    relation = ExecGetRangeTableRelation(estate, (*rc).rti, false);
                }
                ROW_MARK_COPY => {
                    /* no physical table access is required */
                    relation = null_mut();
                }
                _ => {
                    elog!(ERROR, "unrecognized markType: %d", (*rc).markType as c_int);
                    /* relation = NULL;	keep compiler quiet */
                }
            }

            /* Check that relation is a legal target for marking */
            if !relation.is_null() {
                CheckValidRowMarkRel(relation, (*rc).markType);
            }

            erm = palloc_object::<ExecRowMark>();
            (*erm).relation = relation;
            (*erm).relid = relid;
            (*erm).rti = (*rc).rti;
            (*erm).prti = (*rc).prti;
            (*erm).rowmarkId = (*rc).rowmarkId;
            (*erm).markType = (*rc).markType;
            (*erm).strength = (*rc).strength;
            (*erm).waitPolicy = (*rc).waitPolicy;
            (*erm).ermActive = false;
            ItemPointerSetInvalid(&raw mut (*erm).curCtid);
            (*erm).ermExtra = null_mut();

            Assert!(
                (*erm).rti > 0
                    && (*erm).rti <= (*estate).es_range_table_size
                    && (*(*estate)
                        .es_rowmarks
                        .add((*erm).rti.wrapping_sub(1) as usize))
                    .is_null()
            );

            *(*estate)
                .es_rowmarks
                .add((*erm).rti.wrapping_sub(1) as usize) = erm;
        });
    }

    /*
     * Initialize the executor's tuple table to empty.
     */
    (*estate).es_tupleTable = NIL;

    /* signal that this EState is not used for EPQ */
    (*estate).es_epq_active = null_mut();

    /*
     * Initialize private state information for each SubPlan.  We must do this
     * before running ExecInitNode on the main query tree, since
     * ExecInitSubPlan expects to be able to find these entries.
     */
    Assert!((*estate).es_subplanstates == NIL);
    i = 1; /* subplan indices count from 1 */
    foreach!(l, (*plannedstmt).subplans, {
        let subplan: *mut Plan = *lfirst(l) as *mut Plan;
        let subplanstate: *mut PlanState;
        let mut sp_eflags: c_int;

        /*
         * A subplan will never need to do BACKWARD scan nor MARK/RESTORE. If
         * it is a parameterless subplan (not initplan), we suggest that it be
         * prepared to handle REWIND efficiently; otherwise there is no need.
         */
        sp_eflags = eflags & !(EXEC_FLAG_REWIND | EXEC_FLAG_BACKWARD | EXEC_FLAG_MARK);
        if bms_is_member(i, (*plannedstmt).rewindPlanIDs) {
            sp_eflags |= EXEC_FLAG_REWIND;
        }

        subplanstate = ExecInitNode(subplan, estate, sp_eflags);

        (*estate).es_subplanstates =
            lappend((*estate).es_subplanstates, subplanstate as *mut c_void);

        i += 1;
    });

    /*
     * Initialize the private state information for all the nodes in the query
     * tree.  This opens files, allocates storage and leaves us ready to start
     * processing tuples.
     */
    planstate = ExecInitNode(plan, estate, eflags);

    /*
     * Get the tuple descriptor describing the type of tuples to return.
     */
    tupType = ExecGetResultType(planstate);

    /*
     * Initialize the junk filter if needed.  SELECT queries need a filter if
     * there are any junk attrs in the top-level tlist.
     */
    if operation == CMD_SELECT {
        let mut junk_filter_needed: bool = false;
        let mut tlist: *mut ListCell;

        foreach!(tlist, (*plan).targetlist, {
            let tle: *mut TargetEntry = *lfirst(tlist) as *mut TargetEntry;

            if (*tle).resjunk {
                junk_filter_needed = true;
                break;
            }
        });

        if junk_filter_needed {
            let j: *mut JunkFilter;
            let slot: *mut TupleTableSlot;

            slot = ExecInitExtraTupleSlot(estate, null_mut(), &raw const TTSOpsVirtual);
            j = ExecInitJunkFilter((*(*planstate).plan).targetlist, slot);
            (*estate).es_junkFilter = j;

            /* Want to return the cleaned tuple type */
            tupType = (*j).jf_cleanTupType;
        }
    }

    (*queryDesc).tupDesc = tupType;
    (*queryDesc).planstate = planstate;
}

/*
 * Check that a proposed result relation is a legal target for the operation
 *
 * Generally the parser and/or planner should have noticed any such mistake
 * already, but let's make sure.
 *
 * For INSERT ON CONFLICT, the result relation is required to support the
 * onConflictAction, regardless of whether a conflict actually occurs.
 *
 * For MERGE, mergeActions is the list of actions that may be performed.  The
 * result relation is required to support every action, regardless of whether
 * or not they are all executed.
 *
 * Note: when changing this function, you probably also need to look at
 * CheckValidRowMarkRel.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckValidResultRel(
    resultRelInfo: *mut ResultRelInfo,
    operation: CmdType,
    onConflictAction: OnConflictAction,
    mergeActions: *mut List,
) {
    pg_func!(CheckValidResultRel);
    let resultRel: Relation = (*resultRelInfo).ri_RelationDesc;
    let fdwroutine: *mut FdwRoutine;

    /* Expect a fully-formed ResultRelInfo from InitResultRelInfo(). */
    Assert!((*resultRelInfo).ri_needLockTagTuple == IsInplaceUpdateRelation(resultRel));

    match (*(*resultRel).rd_rel).relkind as u8 {
        RELKIND_RELATION | RELKIND_PARTITIONED_TABLE => {
            /*
             * For MERGE, check that the target relation supports each action.
             * For other operations, just check the operation itself.
             */
            if operation == CMD_MERGE {
                foreach_node!(
                    MergeAction,
                    T_MergeAction,
                    action,
                    action__state,
                    mergeActions,
                    {
                        CheckCmdReplicaIdentity(resultRel, (*action).commandType);
                    }
                );
            } else {
                CheckCmdReplicaIdentity(resultRel, operation);
            }

            /*
             * For INSERT ON CONFLICT DO UPDATE, additionally check that the
             * target relation supports UPDATE.
             */
            if onConflictAction == ONCONFLICT_UPDATE {
                CheckCmdReplicaIdentity(resultRel, CMD_UPDATE);
            }
        }
        RELKIND_SEQUENCE => {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot change sequence \"%s\"",
                    RelationGetRelationName(resultRel)
                )
            );
        }
        RELKIND_TOASTVALUE => {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot change TOAST relation \"%s\"",
                    RelationGetRelationName(resultRel)
                )
            );
        }
        RELKIND_VIEW => {
            /*
             * Okay only if there's a suitable INSTEAD OF trigger.  Otherwise,
             * complain, but omit errdetail because we haven't got the
             * information handy (and given that it really shouldn't happen,
             * it's not worth great exertion to get).
             */
            if !view_has_instead_trigger(resultRel, operation, mergeActions) {
                error_view_not_updatable(resultRel, operation, mergeActions, null_mut());
            }
        }
        RELKIND_MATVIEW => {
            if !MatViewIncrementalMaintenanceIsEnabled() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!(
                        "cannot change materialized view \"%s\"",
                        RelationGetRelationName(resultRel)
                    )
                );
            }
        }
        RELKIND_FOREIGN_TABLE => {
            /* Okay only if the FDW supports it */
            fdwroutine = (*resultRelInfo).ri_FdwRoutine;
            match operation {
                CMD_INSERT => {
                    if (*fdwroutine).ExecForeignInsert.is_none() {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                            errmsg!(
                                "cannot insert into foreign table \"%s\"",
                                RelationGetRelationName(resultRel)
                            )
                        );
                    }
                    if (*fdwroutine).IsForeignRelUpdatable.is_some()
                        && ((*fdwroutine).IsForeignRelUpdatable.unwrap_unchecked()(resultRel)
                            & (1 << CMD_INSERT as c_int))
                            == 0
                    {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                            errmsg!(
                                "foreign table \"%s\" does not allow inserts",
                                RelationGetRelationName(resultRel)
                            )
                        );
                    }
                }
                CMD_UPDATE => {
                    if (*fdwroutine).ExecForeignUpdate.is_none() {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                            errmsg!(
                                "cannot update foreign table \"%s\"",
                                RelationGetRelationName(resultRel)
                            )
                        );
                    }
                    if (*fdwroutine).IsForeignRelUpdatable.is_some()
                        && ((*fdwroutine).IsForeignRelUpdatable.unwrap_unchecked()(resultRel)
                            & (1 << CMD_UPDATE as c_int))
                            == 0
                    {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                            errmsg!(
                                "foreign table \"%s\" does not allow updates",
                                RelationGetRelationName(resultRel)
                            )
                        );
                    }
                }
                CMD_DELETE => {
                    if (*fdwroutine).ExecForeignDelete.is_none() {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                            errmsg!(
                                "cannot delete from foreign table \"%s\"",
                                RelationGetRelationName(resultRel)
                            )
                        );
                    }
                    if (*fdwroutine).IsForeignRelUpdatable.is_some()
                        && ((*fdwroutine).IsForeignRelUpdatable.unwrap_unchecked()(resultRel)
                            & (1 << CMD_DELETE as c_int))
                            == 0
                    {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                            errmsg!(
                                "foreign table \"%s\" does not allow deletes",
                                RelationGetRelationName(resultRel)
                            )
                        );
                    }
                }
                _ => {
                    elog!(ERROR, "unrecognized CmdType: %d", operation as c_int);
                }
            }
        }
        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot change relation \"%s\"",
                    RelationGetRelationName(resultRel)
                )
            );
        }
    }
}

/*
 * Check that a proposed rowmark target relation is a legal target
 *
 * In most cases parser and/or planner should have noticed this already, but
 * they don't cover all cases.
 */
unsafe fn CheckValidRowMarkRel(rel: Relation, markType: RowMarkType) {
    pg_func!(CheckValidRowMarkRel);
    let fdwroutine: *mut FdwRoutine;

    match (*(*rel).rd_rel).relkind as u8 {
        RELKIND_RELATION | RELKIND_PARTITIONED_TABLE => { /* OK */ }
        RELKIND_SEQUENCE => {
            /* Must disallow this because we don't vacuum sequences */
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot lock rows in sequence \"%s\"",
                    RelationGetRelationName(rel)
                )
            );
        }
        RELKIND_TOASTVALUE => {
            /* We could allow this, but there seems no good reason to */
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot lock rows in TOAST relation \"%s\"",
                    RelationGetRelationName(rel)
                )
            );
        }
        RELKIND_VIEW => {
            /* Should not get here; planner should have expanded the view */
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot lock rows in view \"%s\"",
                    RelationGetRelationName(rel)
                )
            );
        }
        RELKIND_MATVIEW => {
            /* Allow referencing a matview, but not actual locking clauses */
            if markType != ROW_MARK_REFERENCE {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!(
                        "cannot lock rows in materialized view \"%s\"",
                        RelationGetRelationName(rel)
                    )
                );
            }
        }
        RELKIND_FOREIGN_TABLE => {
            /* Okay only if the FDW supports it */
            fdwroutine = GetFdwRoutineForRelation(rel, false);
            if (*fdwroutine).RefetchForeignRow.is_none() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "cannot lock rows in foreign table \"%s\"",
                        RelationGetRelationName(rel)
                    )
                );
            }
        }
        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot lock rows in relation \"%s\"",
                    RelationGetRelationName(rel)
                )
            );
        }
    }
}

/*
 * Initialize ResultRelInfo data for one result relation
 *
 * Caution: before Postgres 9.1, this function included the relkind checking
 * that's now in CheckValidResultRel, and it also did ExecOpenIndices if
 * appropriate.  Be sure callers cover those needs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitResultRelInfo(
    resultRelInfo: *mut ResultRelInfo,
    resultRelationDesc: Relation,
    resultRelationIndex: Index,
    partition_root_rri: *mut ResultRelInfo,
    instrument_options: c_int,
) {
    MemSet(resultRelInfo, 0, size_of::<ResultRelInfo>());
    (*resultRelInfo).type_ = T_ResultRelInfo;
    (*resultRelInfo).ri_RangeTableIndex = resultRelationIndex;
    (*resultRelInfo).ri_RelationDesc = resultRelationDesc;
    (*resultRelInfo).ri_NumIndices = 0;
    (*resultRelInfo).ri_IndexRelationDescs = null_mut();
    (*resultRelInfo).ri_IndexRelationInfo = null_mut();
    (*resultRelInfo).ri_needLockTagTuple = IsInplaceUpdateRelation(resultRelationDesc);
    /* make a copy so as not to depend on relcache info not changing... */
    (*resultRelInfo).ri_TrigDesc = CopyTriggerDesc((*resultRelationDesc).trigdesc);
    if !(*resultRelInfo).ri_TrigDesc.is_null() {
        let n: c_int = (*(*resultRelInfo).ri_TrigDesc).numtriggers;

        (*resultRelInfo).ri_TrigFunctions = palloc0_array::<FmgrInfo>(n as Size);
        (*resultRelInfo).ri_TrigWhenExprs = palloc0_array::<*mut ExprState>(n as Size);
        if instrument_options != 0 {
            (*resultRelInfo).ri_TrigInstrument = InstrAllocTrigger(n, instrument_options);
        }
    } else {
        (*resultRelInfo).ri_TrigFunctions = null_mut();
        (*resultRelInfo).ri_TrigWhenExprs = null_mut();
        (*resultRelInfo).ri_TrigInstrument = null_mut();
    }
    if (*(*resultRelationDesc).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
        (*resultRelInfo).ri_FdwRoutine = GetFdwRoutineForRelation(resultRelationDesc, true);
    } else {
        (*resultRelInfo).ri_FdwRoutine = null_mut();
    }

    /* The following fields are set later if needed */
    (*resultRelInfo).ri_RowIdAttNo = 0;
    (*resultRelInfo).ri_extraUpdatedCols = null_mut();
    (*resultRelInfo).ri_projectNew = null_mut();
    (*resultRelInfo).ri_newTupleSlot = null_mut();
    (*resultRelInfo).ri_oldTupleSlot = null_mut();
    (*resultRelInfo).ri_projectNewInfoValid = false;
    (*resultRelInfo).ri_FdwState = null_mut();
    (*resultRelInfo).ri_usesFdwDirectModify = false;
    (*resultRelInfo).ri_CheckConstraintExprs = null_mut();
    (*resultRelInfo).ri_GenVirtualNotNullConstraintExprs = null_mut();
    (*resultRelInfo).ri_GeneratedExprsI = null_mut();
    (*resultRelInfo).ri_GeneratedExprsU = null_mut();
    (*resultRelInfo).ri_projectReturning = null_mut();
    (*resultRelInfo).ri_onConflictArbiterIndexes = NIL;
    (*resultRelInfo).ri_onConflict = null_mut();
    (*resultRelInfo).ri_ReturningSlot = null_mut();
    (*resultRelInfo).ri_TrigOldSlot = null_mut();
    (*resultRelInfo).ri_TrigNewSlot = null_mut();
    (*resultRelInfo).ri_AllNullSlot = null_mut();
    (*resultRelInfo).ri_MergeActions[MERGE_WHEN_MATCHED as usize] = NIL;
    (*resultRelInfo).ri_MergeActions[MERGE_WHEN_NOT_MATCHED_BY_SOURCE as usize] = NIL;
    (*resultRelInfo).ri_MergeActions[MERGE_WHEN_NOT_MATCHED_BY_TARGET as usize] = NIL;
    (*resultRelInfo).ri_MergeJoinCondition = null_mut();

    /*
     * Only ExecInitPartitionInfo() and ExecInitPartitionDispatchInfo() pass
     * non-NULL partition_root_rri.  For child relations that are part of the
     * initial query rather than being dynamically added by tuple routing,
     * this field is filled in ExecInitModifyTable().
     */
    (*resultRelInfo).ri_RootResultRelInfo = partition_root_rri;
    /* Set by ExecGetRootToChildMap */
    (*resultRelInfo).ri_RootToChildMap = null_mut();
    (*resultRelInfo).ri_RootToChildMapValid = false;
    /* Set by ExecInitRoutingInfo */
    (*resultRelInfo).ri_PartitionTupleSlot = null_mut();
    (*resultRelInfo).ri_ChildToRootMap = null_mut();
    (*resultRelInfo).ri_ChildToRootMapValid = false;
    (*resultRelInfo).ri_CopyMultiInsertBuffer = null_mut();
}

/*
 * ExecGetTriggerResultRel
 *		Get a ResultRelInfo for a trigger target relation.
 *
 * Most of the time, triggers are fired on one of the result relations of the
 * query, and so we can just return a suitable one we already made and stored
 * in the es_opened_result_relations or es_tuple_routing_result_relations
 * Lists.
 *
 * However, it is sometimes necessary to fire triggers on other relations;
 * this happens mainly when an RI update trigger queues additional triggers
 * on other relations, which will be processed in the context of the outer
 * query.  For efficiency's sake, we want to have a ResultRelInfo for those
 * triggers too; that can avoid repeated re-opening of the relation.  (It
 * also provides a way for EXPLAIN ANALYZE to report the runtimes of such
 * triggers.)  So we make additional ResultRelInfo's as needed, and save them
 * in es_trig_target_relations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetTriggerResultRel(
    estate: *mut EState,
    relid: Oid,
    rootRelInfo: *mut ResultRelInfo,
) -> *mut ResultRelInfo {
    let mut rInfo: *mut ResultRelInfo;
    let mut l: *mut ListCell;
    let rel: Relation;
    let oldcontext: MemoryContext;

    /*
     * Before creating a new ResultRelInfo, check if we've already made and
     * cached one for this relation.  We must ensure that the given
     * 'rootRelInfo' matches the one stored in the cached ResultRelInfo as
     * trigger handling for partitions can result in mixed requirements for
     * what ri_RootResultRelInfo is set to.
     */

    /* Search through the query result relations */
    foreach!(l, (*estate).es_opened_result_relations, {
        rInfo = *lfirst(l) as *mut ResultRelInfo;
        if RelationGetRelid((*rInfo).ri_RelationDesc) == relid
            && (*rInfo).ri_RootResultRelInfo == rootRelInfo
        {
            return rInfo;
        }
    });

    /*
     * Search through the result relations that were created during tuple
     * routing, if any.
     */
    foreach!(l, (*estate).es_tuple_routing_result_relations, {
        rInfo = *lfirst(l) as *mut ResultRelInfo;
        if RelationGetRelid((*rInfo).ri_RelationDesc) == relid
            && (*rInfo).ri_RootResultRelInfo == rootRelInfo
        {
            return rInfo;
        }
    });

    /* Nope, but maybe we already made an extra ResultRelInfo for it */
    foreach!(l, (*estate).es_trig_target_relations, {
        rInfo = *lfirst(l) as *mut ResultRelInfo;
        if RelationGetRelid((*rInfo).ri_RelationDesc) == relid
            && (*rInfo).ri_RootResultRelInfo == rootRelInfo
        {
            return rInfo;
        }
    });
    /* Nope, so we need a new one */

    /*
     * Open the target relation's relcache entry.  We assume that an
     * appropriate lock is still held by the backend from whenever the trigger
     * event got queued, so we need take no new lock here.  Also, we need not
     * recheck the relkind, so no need for CheckValidResultRel.
     */
    rel = table_open(relid, NoLock);

    /*
     * Make the new entry in the right context.
     */
    oldcontext = MemoryContextSwitchTo((*estate).es_query_cxt);
    rInfo = makeNode::<ResultRelInfo>(T_ResultRelInfo);
    InitResultRelInfo(
        rInfo,
        rel,
        0, /* dummy rangetable index */
        rootRelInfo,
        (*estate).es_instrument,
    );
    (*estate).es_trig_target_relations =
        lappend((*estate).es_trig_target_relations, rInfo as *mut c_void);
    MemoryContextSwitchTo(oldcontext);

    /*
     * Currently, we don't need any index information in ResultRelInfos used
     * only for triggers, so no need to call ExecOpenIndices.
     */

    rInfo
}

/*
 * Return the ancestor relations of a given leaf partition result relation
 * up to and including the query's root target relation.
 *
 * These work much like the ones opened by ExecGetTriggerResultRel, except
 * that we need to keep them in a separate list.
 *
 * These are closed by ExecCloseResultRelations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetAncestorResultRels(
    estate: *mut EState,
    resultRelInfo: *mut ResultRelInfo,
) -> *mut List {
    pg_func!(ExecGetAncestorResultRels);
    let rootRelInfo: *mut ResultRelInfo = (*resultRelInfo).ri_RootResultRelInfo;
    let partRel: Relation = (*resultRelInfo).ri_RelationDesc;
    let rootRelOid: Oid;

    if !(*(*partRel).rd_rel).relispartition {
        elog!(
            ERROR,
            "cannot find ancestors of a non-partition result relation"
        );
    }
    Assert!(!rootRelInfo.is_null());
    rootRelOid = RelationGetRelid((*rootRelInfo).ri_RelationDesc);
    if (*resultRelInfo).ri_ancestorResultRels == NIL {
        let mut lc: *mut ListCell;
        let oids: *mut List = get_partition_ancestors(RelationGetRelid(partRel));
        let mut ancResultRels: *mut List = NIL;

        foreach!(lc, oids, {
            let ancOid: Oid = lfirst_oid(lc);
            let ancRel: Relation;
            let rInfo: *mut ResultRelInfo;

            /*
             * Ignore the root ancestor here, and use ri_RootResultRelInfo
             * (below) for it instead.  Also, we stop climbing up the
             * hierarchy when we find the table that was mentioned in the
             * query.
             */
            if ancOid == rootRelOid {
                break;
            }

            /*
             * All ancestors up to the root target relation must have been
             * locked by the planner or AcquireExecutorLocks().
             */
            ancRel = table_open(ancOid, NoLock);
            rInfo = makeNode::<ResultRelInfo>(T_ResultRelInfo);

            /* dummy rangetable index */
            InitResultRelInfo(rInfo, ancRel, 0, null_mut(), (*estate).es_instrument);
            ancResultRels = lappend(ancResultRels, rInfo as *mut c_void);
        });
        ancResultRels = lappend(ancResultRels, rootRelInfo as *mut c_void);
        (*resultRelInfo).ri_ancestorResultRels = ancResultRels;
    }

    /* We must have found some ancestor */
    Assert!((*resultRelInfo).ri_ancestorResultRels != NIL);

    (*resultRelInfo).ri_ancestorResultRels
}

/* ----------------------------------------------------------------
 *		ExecPostprocessPlan
 *
 *		Give plan nodes a final chance to execute before shutdown
 * ----------------------------------------------------------------
 */
unsafe fn ExecPostprocessPlan(estate: *mut EState) {
    let mut lc: *mut ListCell;

    /*
     * Make sure nodes run forward.
     */
    (*estate).es_direction = ForwardScanDirection;

    /*
     * Run any secondary ModifyTable nodes to completion, in case the main
     * query did not fetch all rows from them.  (We do this to ensure that
     * such nodes have predictable results.)
     */
    foreach!(lc, (*estate).es_auxmodifytables, {
        let ps: *mut PlanState = *lfirst(lc) as *mut PlanState;

        loop {
            let slot: *mut TupleTableSlot;

            /* Reset the per-output-tuple exprcontext each time */
            ResetPerTupleExprContext(estate);

            slot = ExecProcNode(ps);

            if TupIsNull(slot) {
                break;
            }
        }
    });
}

/* ----------------------------------------------------------------
 *		ExecEndPlan
 *
 *		Cleans up the query plan -- closes files and frees up storage
 *
 * NOTE: we are no longer very worried about freeing storage per se
 * in this code; FreeExecutorState should be guaranteed to release all
 * memory that needs to be released.  What we are worried about doing
 * is closing relations and dropping buffer pins.  Thus, for example,
 * tuple tables must be cleared or dropped to ensure pins are released.
 * ----------------------------------------------------------------
 */
unsafe fn ExecEndPlan(planstate: *mut PlanState, estate: *mut EState) {
    let mut l: *mut ListCell;

    /*
     * shut down the node-type-specific query processing
     */
    ExecEndNode(planstate);

    /*
     * for subplans too
     */
    foreach!(l, (*estate).es_subplanstates, {
        let subplanstate: *mut PlanState = *lfirst(l) as *mut PlanState;

        ExecEndNode(subplanstate);
    });

    /*
     * destroy the executor's tuple table.  Actually we only care about
     * releasing buffer pins and tupdesc refcounts; there's no need to pfree
     * the TupleTableSlots, since the containing memory context is about to go
     * away anyway.
     */
    ExecResetTupleTable((*estate).es_tupleTable, false);

    /*
     * Close any Relations that have been opened for range table entries or
     * result relations.
     */
    ExecCloseResultRelations(estate);
    ExecCloseRangeTableRelations(estate);
}

/*
 * Close any relations that have been opened for ResultRelInfos.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCloseResultRelations(estate: *mut EState) {
    let mut l: *mut ListCell;

    /*
     * close indexes of result relation(s) if any.  (Rels themselves are
     * closed in ExecCloseRangeTableRelations())
     *
     * In addition, close the stub RTs that may be in each resultrel's
     * ri_ancestorResultRels.
     */
    foreach!(l, (*estate).es_opened_result_relations, {
        let resultRelInfo: *mut ResultRelInfo = *lfirst(l) as *mut ResultRelInfo;
        let mut lc: *mut ListCell;

        ExecCloseIndices(resultRelInfo);
        foreach!(lc, (*resultRelInfo).ri_ancestorResultRels, {
            let rInfo: *mut ResultRelInfo = *lfirst(lc) as *mut ResultRelInfo;

            /*
             * Ancestors with RTI > 0 (should only be the root ancestor) are
             * closed by ExecCloseRangeTableRelations.
             */
            if (*rInfo).ri_RangeTableIndex > 0 {
                continue;
            }

            table_close((*rInfo).ri_RelationDesc, NoLock);
        });
    });

    /*
     * Now close any relations that we opened for trigger target
     * ResultRelInfos.
     */
    ExecCloseTrigTargetRelations(estate);
}

/*
 * Close any relations that have been opened for ResultRelInfos opened
 * specifically for trigger target relations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCloseTrigTargetRelations(estate: *mut EState) {
    let mut l: *mut ListCell;

    /* Close any relations that have been opened by ExecGetTriggerResultRel(). */
    foreach!(l, (*estate).es_trig_target_relations, {
        let resultRelInfo: *mut ResultRelInfo = *lfirst(l) as *mut ResultRelInfo;

        /*
         * Assert this is a "dummy" ResultRelInfo, see above.  Otherwise we
         * might be issuing a duplicate close against a Relation opened by
         * ExecGetRangeTableRelation.
         */
        Assert!((*resultRelInfo).ri_RangeTableIndex == 0);

        /*
         * Since ExecGetTriggerResultRel doesn't call ExecOpenIndices for
         * these rels, we needn't call ExecCloseIndices either.
         */
        Assert!((*resultRelInfo).ri_NumIndices == 0);

        table_close((*resultRelInfo).ri_RelationDesc, NoLock);
    });
}

/*
 * Close all relations opened by ExecGetRangeTableRelation().
 *
 * We do not release any locks we might hold on those rels.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCloseRangeTableRelations(estate: *mut EState) {
    let mut i: c_int;

    i = 0;
    while (i as Index) < (*estate).es_range_table_size {
        if !(*(*estate).es_relations.offset(i as isize)).is_null() {
            table_close(*(*estate).es_relations.offset(i as isize), NoLock);
        }
        i += 1;
    }
}

/* ----------------------------------------------------------------
 *		ExecutePlan
 *
 *		Processes the query plan until we have retrieved 'numberTuples' tuples,
 *		moving in the specified direction.
 *
 *		Runs to completion if numberTuples is 0
 * ----------------------------------------------------------------
 */
/*
 * Inlined into its one caller, as clang inlines the C's static function.
 * Left to itself rustc keeps it apart, and its extra frame (64 bytes on
 * arm64) makes a recursive SQL function reach max_stack_depth about 6%
 * sooner than 19.0 does: the regression test infinite_recurse then reports
 * a shorter error context than the oracle.
 */
#[inline(always)]
unsafe fn ExecutePlan(
    queryDesc: *mut QueryDesc,
    operation: CmdType,
    sendTuples: bool,
    numberTuples: uint64,
    direction: ScanDirection,
    dest: *mut DestReceiver,
) {
    let estate: *mut EState = (*queryDesc).estate;
    let planstate: *mut PlanState = (*queryDesc).planstate;
    let use_parallel_mode: bool;
    let mut slot: *mut TupleTableSlot;
    let mut current_tuple_count: uint64;

    /*
     * initialize local variables
     */
    current_tuple_count = 0;

    /*
     * Set the direction.
     */
    (*estate).es_direction = direction;

    /*
     * Set up parallel mode if appropriate.
     *
     * Parallel mode only supports complete execution of a plan.  If we've
     * already partially executed it, or if the caller asks us to exit early,
     * we must force the plan to run without parallelism.
     */
    if (*queryDesc).already_executed || numberTuples != 0 {
        use_parallel_mode = false;
    } else {
        use_parallel_mode = (*(*queryDesc).plannedstmt).parallelModeNeeded;
    }
    (*queryDesc).already_executed = true;

    (*estate).es_use_parallel_mode = use_parallel_mode;
    if use_parallel_mode {
        EnterParallelMode();
    }

    /*
     * Loop until we've processed the proper number of tuples from the plan.
     */
    loop {
        /* Reset the per-output-tuple exprcontext */
        ResetPerTupleExprContext(estate);

        /*
         * Execute the plan and obtain a tuple
         */
        slot = ExecProcNode(planstate);

        /*
         * if the tuple is null, then we assume there is nothing more to
         * process so we just end the loop...
         */
        if TupIsNull(slot) {
            break;
        }

        /*
         * If we have a junk filter, then project a new tuple with the junk
         * removed.
         *
         * Store this new "clean" tuple in the junkfilter's resultSlot.
         * (Formerly, we stored it back over the "dirty" tuple, which is WRONG
         * because that tuple slot has the wrong descriptor.)
         */
        if !(*estate).es_junkFilter.is_null() {
            slot = ExecFilterJunk((*estate).es_junkFilter, slot);
        }

        /*
         * If we are supposed to send the tuple somewhere, do so. (In
         * practice, this is probably always the case at this point.)
         */
        if sendTuples {
            /*
             * If we are not able to send the tuple, we assume the destination
             * has closed and no more tuples can be sent. If that's the case,
             * end the loop.
             */
            if !(*dest).receiveSlot.unwrap_unchecked()(slot, dest) {
                break;
            }
        }

        /*
         * Count tuples processed, if this is a SELECT.  (For other operation
         * types, the ModifyTable plan node must count the appropriate
         * events.)
         */
        if operation == CMD_SELECT {
            (*estate).es_processed = (*estate).es_processed.wrapping_add(1);
        }

        /*
         * check our tuple count.. if we've processed the proper number then
         * quit, else loop again and process more tuples.  Zero numberTuples
         * means no limit.
         */
        current_tuple_count = current_tuple_count.wrapping_add(1);
        if numberTuples != 0 && numberTuples == current_tuple_count {
            break;
        }
    }

    /*
     * If we know we won't need to back up, we can release resources at this
     * point.
     */
    if ((*estate).es_top_eflags & EXEC_FLAG_BACKWARD) == 0 {
        ExecShutdownNode(planstate);
    }

    if use_parallel_mode {
        ExitParallelMode();
    }
}

/*
 * ExecRelCheck --- check that tuple meets check constraints for result relation
 *
 * Returns NULL if OK, else name of failed check constraint
 */
unsafe fn ExecRelCheck(
    resultRelInfo: *mut ResultRelInfo,
    slot: *mut TupleTableSlot,
    estate: *mut EState,
) -> *const c_char {
    pg_func!(ExecRelCheck);
    let rel: Relation = (*resultRelInfo).ri_RelationDesc;
    let ncheck: c_int = (*(*(*rel).rd_att).constr).num_check as c_int;
    let check: *mut ConstrCheck = (*(*(*rel).rd_att).constr).check;
    let econtext: *mut ExprContext;
    let oldContext: MemoryContext;

    /*
     * CheckNNConstraintFetch let this pass with only a warning, but now we
     * should fail rather than possibly failing to enforce an important
     * constraint.
     */
    if ncheck != (*(*rel).rd_rel).relchecks as c_int {
        elog!(
            ERROR,
            "%d pg_constraint record(s) missing for relation \"%s\"",
            (*(*rel).rd_rel).relchecks as c_int - ncheck,
            RelationGetRelationName(rel)
        );
    }

    /*
     * If first time through for this result relation, build expression
     * nodetrees for rel's constraint expressions.  Keep them in the per-query
     * memory context so they'll survive throughout the query.
     */
    if (*resultRelInfo).ri_CheckConstraintExprs.is_null() {
        oldContext = MemoryContextSwitchTo((*estate).es_query_cxt);
        (*resultRelInfo).ri_CheckConstraintExprs = palloc0_array::<*mut ExprState>(ncheck as Size);
        let mut i: c_int = 0;
        while i < ncheck {
            let mut checkconstr: *mut Expr;

            /* Skip not enforced constraint */
            if !(*check.offset(i as isize)).ccenforced {
                i += 1;
                continue;
            }

            checkconstr = stringToNode((*check.offset(i as isize)).ccbin) as *mut Expr;
            checkconstr =
                expand_generated_columns_in_expr(checkconstr as *mut Node, rel, 1) as *mut Expr;
            *(*resultRelInfo).ri_CheckConstraintExprs.offset(i as isize) =
                ExecPrepareExpr(checkconstr, estate);
            i += 1;
        }
        MemoryContextSwitchTo(oldContext);
    }

    /*
     * We will use the EState's per-tuple context for evaluating constraint
     * expressions (creating it if it's not already there).
     */
    econtext = GetPerTupleExprContext(estate);

    /* Arrange for econtext's scan tuple to be the tuple under test */
    (*econtext).ecxt_scantuple = slot;

    /* And evaluate the constraints */
    let mut i: c_int = 0;
    while i < ncheck {
        let checkconstr: *mut ExprState =
            *(*resultRelInfo).ri_CheckConstraintExprs.offset(i as isize);

        /*
         * NOTE: SQL specifies that a NULL result from a constraint expression
         * is not to be treated as a failure.  Therefore, use ExecCheck not
         * ExecQual.
         */
        if !checkconstr.is_null() && !ExecCheck(checkconstr, econtext) {
            return (*check.offset(i as isize)).ccname;
        }
        i += 1;
    }

    /* NULL result means no error */
    core::ptr::null()
}

/*
 * ExecPartitionCheck --- check that tuple meets the partition constraint.
 *
 * Returns true if it meets the partition constraint.  If the constraint
 * fails and we're asked to emit an error, do so and don't return; otherwise
 * return false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecPartitionCheck(
    resultRelInfo: *mut ResultRelInfo,
    slot: *mut TupleTableSlot,
    estate: *mut EState,
    emitError: bool,
) -> bool {
    let econtext: *mut ExprContext;
    let success: bool;

    /*
     * If first time through, build expression state tree for the partition
     * check expression.  (In the corner case where the partition check
     * expression is empty, ie there's a default partition and nothing else,
     * we'll be fooled into executing this code each time through.  But it's
     * pretty darn cheap in that case, so we don't worry about it.)
     */
    if (*resultRelInfo).ri_PartitionCheckExpr.is_null() {
        /*
         * Ensure that the qual tree and prepared expression are in the
         * query-lifespan context.
         */
        let oldcxt: MemoryContext = MemoryContextSwitchTo((*estate).es_query_cxt);
        let qual: *mut List = RelationGetPartitionQual((*resultRelInfo).ri_RelationDesc);

        (*resultRelInfo).ri_PartitionCheckExpr = ExecPrepareCheck(qual, estate);
        MemoryContextSwitchTo(oldcxt);
    }

    /*
     * We will use the EState's per-tuple context for evaluating constraint
     * expressions (creating it if it's not already there).
     */
    econtext = GetPerTupleExprContext(estate);

    /* Arrange for econtext's scan tuple to be the tuple under test */
    (*econtext).ecxt_scantuple = slot;

    /*
     * As in case of the cataloged constraints, we treat a NULL result as
     * success here, not a failure.
     */
    success = ExecCheck((*resultRelInfo).ri_PartitionCheckExpr, econtext);

    /* if asked to emit error, don't actually return on failure */
    if !success && emitError {
        ExecPartitionCheckEmitError(resultRelInfo, slot, estate);
    }

    success
}

/*
 * ExecPartitionCheckEmitError - Form and emit an error message after a failed
 * partition constraint check.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecPartitionCheckEmitError(
    resultRelInfo: *mut ResultRelInfo,
    mut slot: *mut TupleTableSlot,
    estate: *mut EState,
) {
    pg_func!(ExecPartitionCheckEmitError);
    let root_relid: Oid;
    let tupdesc: TupleDesc;
    let val_desc: *mut c_char;
    let modifiedCols: *mut Bitmapset;

    /*
     * If the tuple has been routed, it's been converted to the partition's
     * rowtype, which might differ from the root table's.  We must convert it
     * back to the root table's rowtype so that val_desc in the error message
     * matches the input tuple.
     */
    if !(*resultRelInfo).ri_RootResultRelInfo.is_null() {
        let rootrel: *mut ResultRelInfo = (*resultRelInfo).ri_RootResultRelInfo;
        let old_tupdesc: TupleDesc;
        let map: *mut AttrMap;

        root_relid = RelationGetRelid((*rootrel).ri_RelationDesc);
        tupdesc = RelationGetDescr((*rootrel).ri_RelationDesc);

        old_tupdesc = RelationGetDescr((*resultRelInfo).ri_RelationDesc);
        /* a reverse map */
        map = build_attrmap_by_name_if_req(old_tupdesc, tupdesc, false);

        /*
         * Partition-specific slot's tupdesc can't be changed, so allocate a
         * new one.
         */
        if !map.is_null() {
            slot = execute_attr_map_slot(
                map,
                slot,
                MakeTupleTableSlot(tupdesc, &raw const TTSOpsVirtual, 0),
            );
        }
        modifiedCols = bms_union(
            ExecGetInsertedCols(rootrel, estate),
            ExecGetUpdatedCols(rootrel, estate),
        );
    } else {
        root_relid = RelationGetRelid((*resultRelInfo).ri_RelationDesc);
        tupdesc = RelationGetDescr((*resultRelInfo).ri_RelationDesc);
        modifiedCols = bms_union(
            ExecGetInsertedCols(resultRelInfo, estate),
            ExecGetUpdatedCols(resultRelInfo, estate),
        );
    }

    val_desc = ExecBuildSlotValueDescription(root_relid, slot, tupdesc, modifiedCols, 64);
    ereport!(
        ERROR,
        errcode(ERRCODE_CHECK_VIOLATION),
        errmsg!(
            "new row for relation \"%s\" violates partition constraint",
            RelationGetRelationName((*resultRelInfo).ri_RelationDesc)
        ),
        if !val_desc.is_null() {
            errdetail!("Failing row contains %s.", val_desc)
        } else {
            0
        },
        errtable((*resultRelInfo).ri_RelationDesc)
    );
}

/*
 * ExecConstraints - check constraints of the tuple in 'slot'
 *
 * This checks the traditional NOT NULL and check constraints.
 *
 * The partition constraint is *NOT* checked.
 *
 * Note: 'slot' contains the tuple to check the constraints of, which may
 * have been converted from the original input tuple after tuple routing.
 * 'resultRelInfo' is the final result relation, after tuple routing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecConstraints(
    resultRelInfo: *mut ResultRelInfo,
    mut slot: *mut TupleTableSlot,
    estate: *mut EState,
) {
    pg_func!(ExecConstraints);
    let mut rel: Relation = (*resultRelInfo).ri_RelationDesc;
    let mut tupdesc: TupleDesc = RelationGetDescr(rel);
    let constr: *mut TupleConstr = (*tupdesc).constr;
    let modifiedCols: *mut Bitmapset;
    let mut notnull_virtual_attrs: *mut List = NIL;

    Assert!(!constr.is_null()); /* we should not be called otherwise */

    /*
     * Verify not-null constraints.
     *
     * Not-null constraints on virtual generated columns are collected and
     * checked separately below.
     */
    if (*constr).has_not_null {
        let mut attnum: AttrNumber = 1;
        while attnum as c_int <= (*tupdesc).natts {
            let att: Form_pg_attribute = TupleDescAttr(tupdesc, attnum as c_int - 1);

            if (*att).attnotnull && (*att).attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char {
                notnull_virtual_attrs = lappend_int(notnull_virtual_attrs, attnum as c_int);
            } else if (*att).attnotnull && slot_attisnull(slot, attnum as c_int) {
                ReportNotNullViolationError(resultRelInfo, slot, estate, attnum as c_int);
            }
            attnum += 1;
        }
    }

    /*
     * Verify not-null constraints on virtual generated column, if any.
     */
    if !notnull_virtual_attrs.is_null() {
        let attnum: AttrNumber;

        attnum = ExecRelGenVirtualNotNull(resultRelInfo, slot, estate, notnull_virtual_attrs);
        if attnum as c_int != InvalidAttrNumber {
            ReportNotNullViolationError(resultRelInfo, slot, estate, attnum as c_int);
        }
    }

    /*
     * Verify check constraints.
     */
    if (*(*rel).rd_rel).relchecks > 0 {
        let failed: *const c_char;

        failed = ExecRelCheck(resultRelInfo, slot, estate);
        if !failed.is_null() {
            let val_desc: *mut c_char;
            let orig_rel: Relation = rel;

            /*
             * If the tuple has been routed, it's been converted to the
             * partition's rowtype, which might differ from the root table's.
             * We must convert it back to the root table's rowtype so that
             * val_desc shown error message matches the input tuple.
             */
            if !(*resultRelInfo).ri_RootResultRelInfo.is_null() {
                let rootrel: *mut ResultRelInfo = (*resultRelInfo).ri_RootResultRelInfo;
                let old_tupdesc: TupleDesc = RelationGetDescr(rel);
                let map: *mut AttrMap;

                tupdesc = RelationGetDescr((*rootrel).ri_RelationDesc);
                /* a reverse map */
                map = build_attrmap_by_name_if_req(old_tupdesc, tupdesc, false);

                /*
                 * Partition-specific slot's tupdesc can't be changed, so
                 * allocate a new one.
                 */
                if !map.is_null() {
                    slot = execute_attr_map_slot(
                        map,
                        slot,
                        MakeTupleTableSlot(tupdesc, &raw const TTSOpsVirtual, 0),
                    );
                }
                modifiedCols = bms_union(
                    ExecGetInsertedCols(rootrel, estate),
                    ExecGetUpdatedCols(rootrel, estate),
                );
                rel = (*rootrel).ri_RelationDesc;
            } else {
                modifiedCols = bms_union(
                    ExecGetInsertedCols(resultRelInfo, estate),
                    ExecGetUpdatedCols(resultRelInfo, estate),
                );
            }
            val_desc = ExecBuildSlotValueDescription(
                RelationGetRelid(rel),
                slot,
                tupdesc,
                modifiedCols,
                64,
            );
            ereport!(
                ERROR,
                errcode(ERRCODE_CHECK_VIOLATION),
                errmsg!(
                    "new row for relation \"%s\" violates check constraint \"%s\"",
                    RelationGetRelationName(orig_rel),
                    failed
                ),
                if !val_desc.is_null() {
                    errdetail!("Failing row contains %s.", val_desc)
                } else {
                    0
                },
                errtableconstraint(orig_rel, failed)
            );
        }
    }
}

/*
 * Verify not-null constraints on virtual generated columns of the given
 * tuple slot.
 *
 * Return value of InvalidAttrNumber means all not-null constraints on virtual
 * generated columns are satisfied.  A return value > 0 means a not-null
 * violation happened for that attribute.
 *
 * notnull_virtual_attrs is the list of the attnums of virtual generated column with
 * not-null constraints.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecRelGenVirtualNotNull(
    resultRelInfo: *mut ResultRelInfo,
    slot: *mut TupleTableSlot,
    estate: *mut EState,
    notnull_virtual_attrs: *mut List,
) -> AttrNumber {
    let rel: Relation = (*resultRelInfo).ri_RelationDesc;
    let econtext: *mut ExprContext;
    let oldContext: MemoryContext;

    /*
     * We implement this by building a NullTest node for each virtual
     * generated column, which we cache in resultRelInfo, and running those
     * through ExecCheck().
     */
    if (*resultRelInfo)
        .ri_GenVirtualNotNullConstraintExprs
        .is_null()
    {
        oldContext = MemoryContextSwitchTo((*estate).es_query_cxt);
        (*resultRelInfo).ri_GenVirtualNotNullConstraintExprs =
            palloc0_array::<*mut ExprState>(list_length(notnull_virtual_attrs) as Size);

        foreach_int!(attnum, attnum__state, notnull_virtual_attrs, {
            let i: c_int = foreach_current_index!(attnum__state);
            let nnulltest: *mut NullTest;

            /* "generated_expression IS NOT NULL" check. */
            nnulltest = makeNode::<NullTest>(T_NullTest);
            (*nnulltest).arg = build_generation_expression(rel, attnum) as *mut Expr;
            (*nnulltest).nulltesttype = IS_NOT_NULL;
            (*nnulltest).argisrow = false;
            (*nnulltest).location = -1;

            *(*resultRelInfo)
                .ri_GenVirtualNotNullConstraintExprs
                .offset(i as isize) = ExecPrepareExpr(nnulltest as *mut Expr, estate);
        });
        MemoryContextSwitchTo(oldContext);
    }

    /*
     * We will use the EState's per-tuple context for evaluating virtual
     * generated column not null constraint expressions (creating it if it's
     * not already there).
     */
    econtext = GetPerTupleExprContext(estate);

    /* Arrange for econtext's scan tuple to be the tuple under test */
    (*econtext).ecxt_scantuple = slot;

    /* And evaluate the check constraints for virtual generated column */
    foreach_int!(attnum, attnum__state, notnull_virtual_attrs, {
        let i: c_int = foreach_current_index!(attnum__state);
        let exprstate: *mut ExprState = *(*resultRelInfo)
            .ri_GenVirtualNotNullConstraintExprs
            .offset(i as isize);

        Assert!(!exprstate.is_null());
        if !ExecCheck(exprstate, econtext) {
            return attnum as AttrNumber;
        }
    });

    /* InvalidAttrNumber result means no error */
    InvalidAttrNumber as AttrNumber
}

/*
 * Report a violation of a not-null constraint that was already detected.
 */
unsafe fn ReportNotNullViolationError(
    resultRelInfo: *mut ResultRelInfo,
    mut slot: *mut TupleTableSlot,
    estate: *mut EState,
    attnum: c_int,
) {
    pg_func!(ReportNotNullViolationError);
    let modifiedCols: *mut Bitmapset;
    let val_desc: *mut c_char;
    let mut rel: Relation = (*resultRelInfo).ri_RelationDesc;
    let orig_rel: Relation = rel;
    let mut tupdesc: TupleDesc = RelationGetDescr(rel);
    let orig_tupdesc: TupleDesc = RelationGetDescr(rel);
    let att: Form_pg_attribute = TupleDescAttr(tupdesc, attnum - 1);

    Assert!(attnum > 0);

    /*
     * If the tuple has been routed, it's been converted to the partition's
     * rowtype, which might differ from the root table's.  We must convert it
     * back to the root table's rowtype so that val_desc shown error message
     * matches the input tuple.
     */
    if !(*resultRelInfo).ri_RootResultRelInfo.is_null() {
        let rootrel: *mut ResultRelInfo = (*resultRelInfo).ri_RootResultRelInfo;
        let map: *mut AttrMap;

        tupdesc = RelationGetDescr((*rootrel).ri_RelationDesc);
        /* a reverse map */
        map = build_attrmap_by_name_if_req(orig_tupdesc, tupdesc, false);

        /*
         * Partition-specific slot's tupdesc can't be changed, so allocate a
         * new one.
         */
        if !map.is_null() {
            slot = execute_attr_map_slot(
                map,
                slot,
                MakeTupleTableSlot(tupdesc, &raw const TTSOpsVirtual, 0),
            );
        }
        modifiedCols = bms_union(
            ExecGetInsertedCols(rootrel, estate),
            ExecGetUpdatedCols(rootrel, estate),
        );
        rel = (*rootrel).ri_RelationDesc;
    } else {
        modifiedCols = bms_union(
            ExecGetInsertedCols(resultRelInfo, estate),
            ExecGetUpdatedCols(resultRelInfo, estate),
        );
    }

    val_desc =
        ExecBuildSlotValueDescription(RelationGetRelid(rel), slot, tupdesc, modifiedCols, 64);
    ereport!(
        ERROR,
        errcode(ERRCODE_NOT_NULL_VIOLATION),
        errmsg!(
            "null value in column \"%s\" of relation \"%s\" violates not-null constraint",
            NameStr(&raw const (*att).attname),
            RelationGetRelationName(orig_rel)
        ),
        if !val_desc.is_null() {
            errdetail!("Failing row contains %s.", val_desc)
        } else {
            0
        },
        errtablecol(orig_rel, attnum)
    );
}

/*
 * ExecWithCheckOptions -- check that tuple satisfies any WITH CHECK OPTIONs
 * of the specified kind.
 *
 * Note that this needs to be called multiple times to ensure that all kinds of
 * WITH CHECK OPTIONs are handled (both those from views which have the WITH
 * CHECK OPTION set and from row-level security policies).  See ExecInsert()
 * and ExecUpdate().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecWithCheckOptions(
    kind: WCOKind,
    resultRelInfo: *mut ResultRelInfo,
    mut slot: *mut TupleTableSlot,
    estate: *mut EState,
) {
    pg_func!(ExecWithCheckOptions);
    let mut rel: Relation = (*resultRelInfo).ri_RelationDesc;
    let mut tupdesc: TupleDesc = RelationGetDescr(rel);
    let econtext: *mut ExprContext;
    let mut l1: *mut ListCell;
    let mut l2: *mut ListCell;

    /*
     * We will use the EState's per-tuple context for evaluating constraint
     * expressions (creating it if it's not already there).
     */
    econtext = GetPerTupleExprContext(estate);

    /* Arrange for econtext's scan tuple to be the tuple under test */
    (*econtext).ecxt_scantuple = slot;

    /* Check each of the constraints */
    forboth!(
        l1,
        (*resultRelInfo).ri_WithCheckOptions,
        l2,
        (*resultRelInfo).ri_WithCheckOptionExprs,
        {
            let wco: *mut WithCheckOption = *lfirst(l1) as *mut WithCheckOption;
            let wcoExpr: *mut ExprState = *lfirst(l2) as *mut ExprState;

            /*
             * Skip any WCOs which are not the kind we are looking for at this
             * time.
             */
            if (*wco).kind != kind {
                continue;
            }

            /*
             * WITH CHECK OPTION checks are intended to ensure that the new tuple
             * is visible (in the case of a view) or that it passes the
             * 'with-check' policy (in the case of row security). If the qual
             * evaluates to NULL or FALSE, then the new tuple won't be included in
             * the view or doesn't pass the 'with-check' policy for the table.
             */
            if !ExecQual(wcoExpr, econtext) {
                let val_desc: *mut c_char;
                let modifiedCols: *mut Bitmapset;

                match (*wco).kind {
                    /*
                     * For WITH CHECK OPTIONs coming from views, we might be
                     * able to provide the details on the row, depending on
                     * the permissions on the relation (that is, if the user
                     * could view it directly anyway).  For RLS violations, we
                     * don't include the data since we don't know if the user
                     * should be able to view the tuple as that depends on the
                     * USING policy.
                     */
                    WCO_VIEW_CHECK => {
                        /* See the comment in ExecConstraints(). */
                        if !(*resultRelInfo).ri_RootResultRelInfo.is_null() {
                            let rootrel: *mut ResultRelInfo = (*resultRelInfo).ri_RootResultRelInfo;
                            let old_tupdesc: TupleDesc = RelationGetDescr(rel);
                            let map: *mut AttrMap;

                            tupdesc = RelationGetDescr((*rootrel).ri_RelationDesc);
                            /* a reverse map */
                            map = build_attrmap_by_name_if_req(old_tupdesc, tupdesc, false);

                            /*
                             * Partition-specific slot's tupdesc can't be changed,
                             * so allocate a new one.
                             */
                            if !map.is_null() {
                                slot = execute_attr_map_slot(
                                    map,
                                    slot,
                                    MakeTupleTableSlot(tupdesc, &raw const TTSOpsVirtual, 0),
                                );
                            }

                            modifiedCols = bms_union(
                                ExecGetInsertedCols(rootrel, estate),
                                ExecGetUpdatedCols(rootrel, estate),
                            );
                            rel = (*rootrel).ri_RelationDesc;
                        } else {
                            modifiedCols = bms_union(
                                ExecGetInsertedCols(resultRelInfo, estate),
                                ExecGetUpdatedCols(resultRelInfo, estate),
                            );
                        }
                        val_desc = ExecBuildSlotValueDescription(
                            RelationGetRelid(rel),
                            slot,
                            tupdesc,
                            modifiedCols,
                            64,
                        );

                        ereport!(
                            ERROR,
                            errcode(ERRCODE_WITH_CHECK_OPTION_VIOLATION),
                            errmsg!(
                                "new row violates check option for view \"%s\"",
                                (*wco).relname
                            ),
                            if !val_desc.is_null() {
                                errdetail!("Failing row contains %s.", val_desc)
                            } else {
                                0
                            }
                        );
                    }
                    WCO_VIEW_CONFLICT_CHECK => {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                            errmsg!(
                                "conflicting row is not visible through view \"%s\"",
                                (*wco).relname
                            )
                        );
                    }
                    WCO_RLS_INSERT_CHECK | WCO_RLS_UPDATE_CHECK => {
                        if !(*wco).polname.is_null() {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                                errmsg!(
                                    "new row violates row-level security policy \"%s\" for table \"%s\"",
                                    (*wco).polname,
                                    (*wco).relname
                                )
                            );
                        } else {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                                errmsg!(
                                    "new row violates row-level security policy for table \"%s\"",
                                    (*wco).relname
                                )
                            );
                        }
                    }
                    WCO_RLS_MERGE_UPDATE_CHECK | WCO_RLS_MERGE_DELETE_CHECK => {
                        if !(*wco).polname.is_null() {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                                errmsg!(
                                    "target row violates row-level security policy \"%s\" (USING expression) for table \"%s\"",
                                    (*wco).polname,
                                    (*wco).relname
                                )
                            );
                        } else {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                                errmsg!(
                                    "target row violates row-level security policy (USING expression) for table \"%s\"",
                                    (*wco).relname
                                )
                            );
                        }
                    }
                    WCO_RLS_CONFLICT_CHECK => {
                        if !(*wco).polname.is_null() {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                                errmsg!(
                                    "new row violates row-level security policy \"%s\" (USING expression) for table \"%s\"",
                                    (*wco).polname,
                                    (*wco).relname
                                )
                            );
                        } else {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                                errmsg!(
                                    "new row violates row-level security policy (USING expression) for table \"%s\"",
                                    (*wco).relname
                                )
                            );
                        }
                    }
                    _ => {
                        elog!(ERROR, "unrecognized WCO kind: %u", (*wco).kind);
                    }
                }
            }
        }
    );
}

/*
 * ExecBuildSlotValueDescription -- construct a string representing a tuple
 *
 * This is intentionally very similar to BuildIndexValueDescription, but
 * unlike that function, we truncate long field values (to at most maxfieldlen
 * bytes).  That seems necessary here since heap field values could be very
 * long, whereas index entries typically aren't so wide.
 *
 * Also, unlike the case with index entries, we need to be prepared to ignore
 * dropped columns.  We used to use the slot's tuple descriptor to decode the
 * data, but the slot's descriptor doesn't identify dropped columns, so we
 * now need to be passed the relation's descriptor.
 *
 * Note that, like BuildIndexValueDescription, if the user does not have
 * permission to view any of the columns involved, a NULL is returned.  Unlike
 * BuildIndexValueDescription, if the user has access to view a subset of the
 * column involved, that subset will be returned with a key identifying which
 * columns they are.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBuildSlotValueDescription(
    reloid: Oid,
    slot: *mut TupleTableSlot,
    tupdesc: TupleDesc,
    modifiedCols: *mut Bitmapset,
    maxfieldlen: c_int,
) -> *mut c_char {
    let mut buf: StringInfoData = core::mem::zeroed(); /* uninitialized in the C */
    let mut collist: StringInfoData = core::mem::zeroed(); /* uninitialized in the C */
    let mut write_comma: bool = false;
    let mut write_comma_collist: bool = false;
    let mut i: c_int;
    let mut aclresult: AclResult;
    let mut table_perm: bool = false;
    let mut any_perm: bool = false;

    /*
     * Check if RLS is enabled and should be active for the relation; if so,
     * then don't return anything.  Otherwise, go through normal permission
     * checks.
     */
    if check_enable_rls(reloid, InvalidOid, true) == RLS_ENABLED as c_int {
        return null_mut();
    }

    initStringInfo(&raw mut buf);

    appendStringInfoChar(&raw mut buf, b'(' as c_char);

    /*
     * Check if the user has permissions to see the row.  Table-level SELECT
     * allows access to all columns.  If the user does not have table-level
     * SELECT then we check each column and include those the user has SELECT
     * rights on.  Additionally, we always include columns the user provided
     * data for.
     */
    aclresult = pg_class_aclcheck(reloid, GetUserId(), ACL_SELECT as AclMode);
    if aclresult != ACLCHECK_OK {
        /* Set up the buffer for the column list */
        initStringInfo(&raw mut collist);
        appendStringInfoChar(&raw mut collist, b'(' as c_char);
    } else {
        any_perm = true;
        table_perm = any_perm;
    }

    /* Make sure the tuple is fully deconstructed */
    slot_getallattrs(slot);

    i = 0;
    while i < (*tupdesc).natts {
        let mut column_perm: bool = false;
        let val: *mut c_char;
        let mut vallen: c_int;
        let att: Form_pg_attribute = TupleDescAttr(tupdesc, i);

        /* ignore dropped columns */
        if (*att).attisdropped {
            i += 1;
            continue;
        }

        if !table_perm {
            /*
             * No table-level SELECT, so need to make sure they either have
             * SELECT rights on the column or that they have provided the data
             * for the column.  If not, omit this column from the error
             * message.
             */
            aclresult =
                pg_attribute_aclcheck(reloid, (*att).attnum, GetUserId(), ACL_SELECT as AclMode);
            if bms_is_member(
                (*att).attnum as c_int - FirstLowInvalidHeapAttributeNumber,
                modifiedCols,
            ) || aclresult == ACLCHECK_OK
            {
                any_perm = true;
                column_perm = any_perm;

                if write_comma_collist {
                    appendStringInfoString(&raw mut collist, c", ".as_ptr());
                } else {
                    write_comma_collist = true;
                }

                appendStringInfoString(&raw mut collist, NameStr(&raw const (*att).attname));
            }
        }

        if table_perm || column_perm {
            if (*att).attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char {
                val = c"virtual".as_ptr() as *mut c_char;
            } else if *(*slot).tts_isnull.offset(i as isize) {
                val = c"null".as_ptr() as *mut c_char;
            } else {
                let mut foutoid: Oid = 0; /* uninitialized in the C */
                let mut typisvarlena: bool = false; /* uninitialized in the C */

                getTypeOutputInfo((*att).atttypid, &raw mut foutoid, &raw mut typisvarlena);
                val = OidOutputFunctionCall(foutoid, *(*slot).tts_values.offset(i as isize));
            }

            if write_comma {
                appendStringInfoString(&raw mut buf, c", ".as_ptr());
            } else {
                write_comma = true;
            }

            /* truncate if needed */
            vallen = libc::strlen(val) as c_int;
            if vallen <= maxfieldlen {
                appendBinaryStringInfo(&raw mut buf, val as *const c_void, vallen);
            } else {
                vallen = pg_mbcliplen(val, vallen, maxfieldlen);
                appendBinaryStringInfo(&raw mut buf, val as *const c_void, vallen);
                appendStringInfoString(&raw mut buf, c"...".as_ptr());
            }
        }
        i += 1;
    }

    /* If we end up with zero columns being returned, then return NULL. */
    if !any_perm {
        return null_mut();
    }

    appendStringInfoChar(&raw mut buf, b')' as c_char);

    if !table_perm {
        appendStringInfoString(&raw mut collist, c") = ".as_ptr());
        appendBinaryStringInfo(&raw mut collist, buf.data as *const c_void, buf.len);

        return collist.data;
    }

    buf.data
}

/*
 * ExecUpdateLockMode -- find the appropriate UPDATE tuple lock mode for a
 * given ResultRelInfo
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecUpdateLockMode(
    estate: *mut EState,
    relinfo: *mut ResultRelInfo,
) -> LockTupleMode {
    let keyCols: *mut Bitmapset;
    let updatedCols: *mut Bitmapset;

    /*
     * Compute lock mode to use.  If columns that are part of the key have not
     * been modified, then we can use a weaker lock, allowing for better
     * concurrency.
     */
    updatedCols = ExecGetAllUpdatedCols(relinfo, estate);
    keyCols = RelationGetIndexAttrBitmap((*relinfo).ri_RelationDesc, INDEX_ATTR_BITMAP_KEY);

    if bms_overlap(keyCols, updatedCols) {
        return LockTupleExclusive;
    }

    LockTupleNoKeyExclusive
}

/*
 * ExecFindRowMark -- find the ExecRowMark struct for given rangetable index
 *
 * If no such struct, either return NULL or throw error depending on missing_ok
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecFindRowMark(
    estate: *mut EState,
    rti: Index,
    missing_ok: bool,
) -> *mut ExecRowMark {
    pg_func!(ExecFindRowMark);
    if rti > 0 && rti <= (*estate).es_range_table_size && !(*estate).es_rowmarks.is_null() {
        let erm: *mut ExecRowMark = *(*estate).es_rowmarks.add(rti.wrapping_sub(1) as usize);

        if !erm.is_null() {
            return erm;
        }
    }
    if !missing_ok {
        elog!(
            ERROR,
            "failed to find ExecRowMark for rangetable index %u",
            rti
        );
    }
    null_mut()
}

/*
 * ExecBuildAuxRowMark -- create an ExecAuxRowMark struct
 *
 * Inputs are the underlying ExecRowMark struct and the targetlist of the
 * input plan node (not planstate node!).  We need the latter to find out
 * the column numbers of the resjunk columns.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBuildAuxRowMark(
    erm: *mut ExecRowMark,
    targetlist: *mut List,
) -> *mut ExecAuxRowMark {
    pg_func!(ExecBuildAuxRowMark);
    let aerm: *mut ExecAuxRowMark = palloc0_object::<ExecAuxRowMark>();
    let mut resname: [c_char; 32] = [0; 32]; /* uninitialized in the C */

    (*aerm).rowmark = erm;

    /* Look up the resjunk columns associated with this rowmark */
    if (*erm).markType != ROW_MARK_COPY {
        /* need ctid for all methods other than COPY */
        snprintf!(
            resname.as_mut_ptr(),
            size_of::<[c_char; 32]>(),
            "ctid%u",
            (*erm).rowmarkId
        );
        (*aerm).ctidAttNo = ExecFindJunkAttributeInTlist(targetlist, resname.as_ptr());
        if !AttributeNumberIsValid((*aerm).ctidAttNo) {
            elog!(ERROR, "could not find junk %s column", resname.as_ptr());
        }
    } else {
        /* need wholerow if COPY */
        snprintf!(
            resname.as_mut_ptr(),
            size_of::<[c_char; 32]>(),
            "wholerow%u",
            (*erm).rowmarkId
        );
        (*aerm).wholeAttNo = ExecFindJunkAttributeInTlist(targetlist, resname.as_ptr());
        if !AttributeNumberIsValid((*aerm).wholeAttNo) {
            elog!(ERROR, "could not find junk %s column", resname.as_ptr());
        }
    }

    /* if child rel, need tableoid */
    if (*erm).rti != (*erm).prti {
        snprintf!(
            resname.as_mut_ptr(),
            size_of::<[c_char; 32]>(),
            "tableoid%u",
            (*erm).rowmarkId
        );
        (*aerm).toidAttNo = ExecFindJunkAttributeInTlist(targetlist, resname.as_ptr());
        if !AttributeNumberIsValid((*aerm).toidAttNo) {
            elog!(ERROR, "could not find junk %s column", resname.as_ptr());
        }
    }

    aerm
}

/*
 * EvalPlanQual logic --- recheck modified tuple(s) to see if we want to
 * process the updated version under READ COMMITTED rules.
 *
 * See backend/executor/README for some info about how this works.
 */

/*
 * Check the updated version of a tuple to see if we want to process it under
 * READ COMMITTED rules.
 *
 *	epqstate - state for EvalPlanQual rechecking
 *	relation - table containing tuple
 *	rti - rangetable index of table containing tuple
 *	inputslot - tuple for processing - this can be the slot from
 *		EvalPlanQualSlot() for this rel, for increased efficiency.
 *
 * This tests whether the tuple in inputslot still matches the relevant
 * quals. For that result to be useful, typically the input tuple has to be
 * last row version (otherwise the result isn't particularly useful) and
 * locked (otherwise the result might be out of date). That's typically
 * achieved by using table_tuple_lock() with the
 * TUPLE_LOCK_FLAG_FIND_LAST_VERSION flag.
 *
 * Returns a slot containing the new candidate update/delete tuple, or
 * NULL if we determine we shouldn't process the row.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EvalPlanQual(
    epqstate: *mut EPQState,
    relation: Relation,
    rti: Index,
    inputslot: *mut TupleTableSlot,
) -> *mut TupleTableSlot {
    let slot: *mut TupleTableSlot;
    let testslot: *mut TupleTableSlot;

    Assert!(rti > 0);

    /*
     * Need to run a recheck subquery.  Initialize or reinitialize EPQ state.
     */
    EvalPlanQualBegin(epqstate);

    /*
     * Callers will often use the EvalPlanQualSlot to store the tuple to avoid
     * an unnecessary copy.
     */
    testslot = EvalPlanQualSlot(epqstate, relation, rti);
    if testslot != inputslot {
        ExecCopySlot(testslot, inputslot);
    }

    /*
     * Mark that an EPQ tuple is available for this relation.  (If there is
     * more than one result relation, the others remain marked as having no
     * tuple available.)
     */
    *(*epqstate).relsubs_done.add(rti.wrapping_sub(1) as usize) = false;
    *(*epqstate)
        .relsubs_blocked
        .add(rti.wrapping_sub(1) as usize) = false;

    /*
     * Run the EPQ query.  We assume it will return at most one tuple.
     */
    slot = EvalPlanQualNext(epqstate);

    /*
     * If we got a tuple, force the slot to materialize the tuple so that it
     * is not dependent on any local state in the EPQ query (in particular,
     * it's highly likely that the slot contains references to any pass-by-ref
     * datums that may be present in copyTuple).  As with the next step, this
     * is to guard against early re-use of the EPQ query.
     */
    if !TupIsNull(slot) {
        ExecMaterializeSlot(slot);
    }

    /*
     * Clear out the test tuple, and mark that no tuple is available here.
     * This is needed in case the EPQ state is re-used to test a tuple for a
     * different target relation.
     */
    ExecClearTuple(testslot);
    *(*epqstate)
        .relsubs_blocked
        .add(rti.wrapping_sub(1) as usize) = true;

    slot
}

/*
 * EvalPlanQualInit -- initialize during creation of a plan state node
 * that might need to invoke EPQ processing.
 *
 * If the caller intends to use EvalPlanQual(), resultRelations should be
 * a list of RT indexes of potential target relations for EvalPlanQual(),
 * and we will arrange that the other listed relations don't return any
 * tuple during an EvalPlanQual() call.  Otherwise resultRelations
 * should be NIL.
 *
 * Note: subplan/auxrowmarks can be NULL/NIL if they will be set later
 * with EvalPlanQualSetPlan.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EvalPlanQualInit(
    epqstate: *mut EPQState,
    parentestate: *mut EState,
    subplan: *mut Plan,
    auxrowmarks: *mut List,
    epqParam: c_int,
    resultRelations: *mut List,
) {
    let rtsize: Index = (*parentestate).es_range_table_size;

    /* initialize data not changing over EPQState's lifetime */
    (*epqstate).parentestate = parentestate;
    (*epqstate).epqParam = epqParam;
    (*epqstate).resultRelations = resultRelations;

    /*
     * Allocate space to reference a slot for each potential rti - do so now
     * rather than in EvalPlanQualBegin(), as done for other dynamically
     * allocated resources, so EvalPlanQualSlot() can be used to hold tuples
     * that *may* need EPQ later, without forcing the overhead of
     * EvalPlanQualBegin().
     */
    (*epqstate).tuple_table = NIL;
    (*epqstate).relsubs_slot = palloc0_array::<*mut TupleTableSlot>(rtsize as Size);

    /* ... and remember data that EvalPlanQualBegin will need */
    (*epqstate).plan = subplan;
    (*epqstate).arowMarks = auxrowmarks;

    /* ... and mark the EPQ state inactive */
    (*epqstate).origslot = null_mut();
    (*epqstate).recheckestate = null_mut();
    (*epqstate).recheckplanstate = null_mut();
    (*epqstate).relsubs_rowmark = null_mut();
    (*epqstate).relsubs_done = null_mut();
    (*epqstate).relsubs_blocked = null_mut();
}

/*
 * EvalPlanQualSetPlan -- set or change subplan of an EPQState.
 *
 * We used to need this so that ModifyTable could deal with multiple subplans.
 * It could now be refactored out of existence.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EvalPlanQualSetPlan(
    epqstate: *mut EPQState,
    subplan: *mut Plan,
    auxrowmarks: *mut List,
) {
    /* If we have a live EPQ query, shut it down */
    EvalPlanQualEnd(epqstate);
    /* And set/change the plan pointer */
    (*epqstate).plan = subplan;
    /* The rowmarks depend on the plan, too */
    (*epqstate).arowMarks = auxrowmarks;
}

/*
 * Return, and create if necessary, a slot for an EPQ test tuple.
 *
 * Note this only requires EvalPlanQualInit() to have been called,
 * EvalPlanQualBegin() is not necessary.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EvalPlanQualSlot(
    epqstate: *mut EPQState,
    relation: Relation,
    rti: Index,
) -> *mut TupleTableSlot {
    let slot: *mut *mut TupleTableSlot;

    Assert!(!relation.is_null());
    Assert!(rti > 0 && rti <= (*(*epqstate).parentestate).es_range_table_size);
    slot = (*epqstate).relsubs_slot.add(rti.wrapping_sub(1) as usize);

    if (*slot).is_null() {
        let oldcontext: MemoryContext;

        oldcontext = MemoryContextSwitchTo((*(*epqstate).parentestate).es_query_cxt);
        *slot = table_slot_create(relation, &raw mut (*epqstate).tuple_table);
        MemoryContextSwitchTo(oldcontext);
    }

    *slot
}

/*
 * Fetch the current row value for a non-locked relation, identified by rti,
 * that needs to be scanned by an EvalPlanQual operation.  origslot must have
 * been set to contain the current result row (top-level row) that we need to
 * recheck.  Returns true if a substitution tuple was found, false if not.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EvalPlanQualFetchRowMark(
    epqstate: *mut EPQState,
    rti: Index,
    slot: *mut TupleTableSlot,
) -> bool {
    pg_func!(EvalPlanQualFetchRowMark);
    let earm: *mut ExecAuxRowMark = *(*epqstate)
        .relsubs_rowmark
        .add(rti.wrapping_sub(1) as usize);
    let erm: *mut ExecRowMark;
    let mut datum: Datum;
    let mut isNull: bool = false; /* uninitialized in the C */

    Assert!(!earm.is_null());
    Assert!(!(*epqstate).origslot.is_null());

    erm = (*earm).rowmark;

    if RowMarkRequiresRowShareLock((*erm).markType) {
        elog!(ERROR, "EvalPlanQual doesn't support locking rowmarks");
    }

    /* if child rel, must check whether it produced this row */
    if (*erm).rti != (*erm).prti {
        let tableoid: Oid;

        datum = ExecGetJunkAttribute((*epqstate).origslot, (*earm).toidAttNo, &raw mut isNull);
        /* non-locked rels could be on the inside of outer joins */
        if isNull {
            return false;
        }

        tableoid = DatumGetObjectId(datum);

        Assert!(OidIsValid((*erm).relid));
        if tableoid != (*erm).relid {
            /* this child is inactive right now */
            return false;
        }
    }

    if (*erm).markType == ROW_MARK_REFERENCE {
        Assert!(!(*erm).relation.is_null());

        /* fetch the tuple's ctid */
        datum = ExecGetJunkAttribute((*epqstate).origslot, (*earm).ctidAttNo, &raw mut isNull);
        /* non-locked rels could be on the inside of outer joins */
        if isNull {
            return false;
        }

        /* fetch requests on foreign tables must be passed to their FDW */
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
                (*epqstate).recheckestate,
                erm,
                datum,
                slot,
                &raw mut updated,
            );
            if TupIsNull(slot) {
                elog!(ERROR, "failed to fetch tuple for EvalPlanQual recheck");
            }

            /*
             * Ideally we'd insist on updated == false here, but that assumes
             * that FDWs can track that exactly, which they might not be able
             * to.  So just ignore the flag.
             */
            true
        } else {
            /* ordinary table, fetch the tuple */
            if !table_tuple_fetch_row_version(
                (*erm).relation,
                DatumGetPointer(datum) as ItemPointer,
                SnapshotAny(),
                slot,
            ) {
                elog!(ERROR, "failed to fetch tuple for EvalPlanQual recheck");
            }
            true
        }
    } else {
        Assert!((*erm).markType == ROW_MARK_COPY);

        /* fetch the whole-row Var for the relation */
        datum = ExecGetJunkAttribute((*epqstate).origslot, (*earm).wholeAttNo, &raw mut isNull);
        /* non-locked rels could be on the inside of outer joins */
        if isNull {
            return false;
        }

        ExecStoreHeapTupleDatum(datum, slot);
        true
    }
}

/*
 * Fetch the next row (if any) from EvalPlanQual testing
 *
 * (In practice, there should never be more than one row...)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EvalPlanQualNext(epqstate: *mut EPQState) -> *mut TupleTableSlot {
    let oldcontext: MemoryContext;
    let slot: *mut TupleTableSlot;

    oldcontext = MemoryContextSwitchTo((*(*epqstate).recheckestate).es_query_cxt);
    slot = ExecProcNode((*epqstate).recheckplanstate);
    MemoryContextSwitchTo(oldcontext);

    slot
}

/*
 * Initialize or reset an EvalPlanQual state tree
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EvalPlanQualBegin(epqstate: *mut EPQState) {
    let parentestate: *mut EState = (*epqstate).parentestate;
    let recheckestate: *mut EState = (*epqstate).recheckestate;

    if recheckestate.is_null() {
        /* First time through, so create a child EState */
        EvalPlanQualStart(epqstate, (*epqstate).plan);
    } else {
        /*
         * We already have a suitable child EPQ tree, so just reset it.
         */
        let rtsize: Index = (*parentestate).es_range_table_size;
        let rcplanstate: *mut PlanState = (*epqstate).recheckplanstate;

        /*
         * Reset the relsubs_done[] flags to equal relsubs_blocked[], so that
         * the EPQ run will never attempt to fetch tuples from blocked target
         * relations.
         */
        libc::memcpy(
            (*epqstate).relsubs_done as *mut c_void,
            (*epqstate).relsubs_blocked as *const c_void,
            (rtsize as Size).wrapping_mul(size_of::<bool>()),
        );

        /* Recopy current values of parent parameters */
        if (*(*parentestate).es_plannedstmt).paramExecTypes != NIL {
            let mut i: c_int;

            /*
             * Force evaluation of any InitPlan outputs that could be needed
             * by the subplan, just in case they got reset since
             * EvalPlanQualStart (see comments therein).
             */
            ExecSetParamPlanMulti(
                (*(*rcplanstate).plan).extParam,
                GetPerTupleExprContext(parentestate),
            );

            i = list_length((*(*parentestate).es_plannedstmt).paramExecTypes);

            loop {
                i -= 1;
                if i < 0 {
                    break;
                }
                /* copy value if any, but not execPlan link */
                (*(*recheckestate).es_param_exec_vals.offset(i as isize)).value =
                    (*(*parentestate).es_param_exec_vals.offset(i as isize)).value;
                (*(*recheckestate).es_param_exec_vals.offset(i as isize)).isnull =
                    (*(*parentestate).es_param_exec_vals.offset(i as isize)).isnull;
            }
        }

        /*
         * Mark child plan tree as needing rescan at all scan nodes.  The
         * first ExecProcNode will take care of actually doing the rescan.
         */
        (*rcplanstate).chgParam = bms_add_member((*rcplanstate).chgParam, (*epqstate).epqParam);
    }
}

/*
 * Start execution of an EvalPlanQual plan tree.
 *
 * This is a cut-down version of ExecutorStart(): we copy some state from
 * the top-level estate rather than initializing it fresh.
 */
unsafe fn EvalPlanQualStart(epqstate: *mut EPQState, planTree: *mut Plan) {
    let parentestate: *mut EState = (*epqstate).parentestate;
    let rtsize: Index = (*parentestate).es_range_table_size;
    let rcestate: *mut EState;
    let oldcontext: MemoryContext;
    let mut l: *mut ListCell;

    rcestate = CreateExecutorState();
    (*epqstate).recheckestate = rcestate;

    oldcontext = MemoryContextSwitchTo((*rcestate).es_query_cxt);

    /* signal that this is an EState for executing EPQ */
    (*rcestate).es_epq_active = epqstate;

    /*
     * Child EPQ EStates share the parent's copy of unchanging state such as
     * the snapshot, rangetable, and external Param info.  They need their own
     * copies of local state, including a tuple table, es_param_exec_vals,
     * result-rel info, etc.
     */
    (*rcestate).es_direction = ForwardScanDirection;
    (*rcestate).es_snapshot = (*parentestate).es_snapshot;
    (*rcestate).es_crosscheck_snapshot = (*parentestate).es_crosscheck_snapshot;
    (*rcestate).es_range_table = (*parentestate).es_range_table;
    (*rcestate).es_range_table_size = (*parentestate).es_range_table_size;
    (*rcestate).es_relations = (*parentestate).es_relations;
    (*rcestate).es_rowmarks = (*parentestate).es_rowmarks;
    (*rcestate).es_rteperminfos = (*parentestate).es_rteperminfos;
    (*rcestate).es_plannedstmt = (*parentestate).es_plannedstmt;
    (*rcestate).es_junkFilter = (*parentestate).es_junkFilter;
    (*rcestate).es_output_cid = (*parentestate).es_output_cid;
    (*rcestate).es_queryEnv = (*parentestate).es_queryEnv;

    /*
     * ResultRelInfos needed by subplans are initialized from scratch when the
     * subplans themselves are initialized.
     */
    (*rcestate).es_result_relations = null_mut();
    /* es_trig_target_relations must NOT be copied */
    (*rcestate).es_top_eflags = (*parentestate).es_top_eflags;
    (*rcestate).es_instrument = (*parentestate).es_instrument;
    /* es_auxmodifytables must NOT be copied */

    /*
     * The external param list is simply shared from parent.  The internal
     * param workspace has to be local state, but we copy the initial values
     * from the parent, so as to have access to any param values that were
     * already set from other parts of the parent's plan tree.
     */
    (*rcestate).es_param_list_info = (*parentestate).es_param_list_info;
    if (*(*parentestate).es_plannedstmt).paramExecTypes != NIL {
        let mut i: c_int;

        /*
         * Force evaluation of any InitPlan outputs that could be needed by
         * the subplan.  (With more complexity, maybe we could postpone this
         * till the subplan actually demands them, but it doesn't seem worth
         * the trouble; this is a corner case already, since usually the
         * InitPlans would have been evaluated before reaching EvalPlanQual.)
         *
         * This will not touch output params of InitPlans that occur somewhere
         * within the subplan tree, only those that are attached to the
         * ModifyTable node or above it and are referenced within the subplan.
         * That's OK though, because the planner would only attach such
         * InitPlans to a lower-level SubqueryScan node, and EPQ execution
         * will not descend into a SubqueryScan.
         *
         * The EState's per-output-tuple econtext is sufficiently short-lived
         * for this, since it should get reset before there is any chance of
         * doing EvalPlanQual again.
         */
        ExecSetParamPlanMulti((*planTree).extParam, GetPerTupleExprContext(parentestate));

        /* now make the internal param workspace ... */
        i = list_length((*(*parentestate).es_plannedstmt).paramExecTypes);
        (*rcestate).es_param_exec_vals = palloc0_array::<ParamExecData>(i as Size);
        /* ... and copy down all values, whether really needed or not */
        loop {
            i -= 1;
            if i < 0 {
                break;
            }
            /* copy value if any, but not execPlan link */
            (*(*rcestate).es_param_exec_vals.offset(i as isize)).value =
                (*(*parentestate).es_param_exec_vals.offset(i as isize)).value;
            (*(*rcestate).es_param_exec_vals.offset(i as isize)).isnull =
                (*(*parentestate).es_param_exec_vals.offset(i as isize)).isnull;
        }
    }

    /*
     * Copy es_unpruned_relids so that pruned relations are ignored by
     * ExecInitLockRows() and ExecInitModifyTable() when initializing the plan
     * trees below.
     */
    (*rcestate).es_unpruned_relids = (*parentestate).es_unpruned_relids;

    /*
     * Also make the PartitionPruneInfo and the results of pruning available.
     * These need to match exactly so that we initialize all the same Append
     * and MergeAppend subplans as the parent did.
     */
    (*rcestate).es_part_prune_infos = (*parentestate).es_part_prune_infos;
    (*rcestate).es_part_prune_results = (*parentestate).es_part_prune_results;

    /* We'll also borrow the es_partition_directory from the parent state */
    (*rcestate).es_partition_directory = (*parentestate).es_partition_directory;

    /*
     * The PartitionPruneStates can't be borrowed, though, since exec pruning
     * must see our own es_param_exec_vals.
     */
    ExecCreatePartitionPruneStates(rcestate);

    /*
     * Initialize private state information for each SubPlan.  We must do this
     * before running ExecInitNode on the main query tree, since
     * ExecInitSubPlan expects to be able to find these entries. Some of the
     * SubPlans might not be used in the part of the plan tree we intend to
     * run, but since it's not easy to tell which, we just initialize them
     * all.
     */
    Assert!((*rcestate).es_subplanstates == NIL);
    foreach!(l, (*(*parentestate).es_plannedstmt).subplans, {
        let subplan: *mut Plan = *lfirst(l) as *mut Plan;
        let subplanstate: *mut PlanState;

        subplanstate = ExecInitNode(subplan, rcestate, 0);
        (*rcestate).es_subplanstates =
            lappend((*rcestate).es_subplanstates, subplanstate as *mut c_void);
    });

    /*
     * Build an RTI indexed array of rowmarks, so that
     * EvalPlanQualFetchRowMark() can efficiently access the to be fetched
     * rowmark.
     */
    (*epqstate).relsubs_rowmark = palloc0_array::<*mut ExecAuxRowMark>(rtsize as Size);
    foreach!(l, (*epqstate).arowMarks, {
        let earm: *mut ExecAuxRowMark = *lfirst(l) as *mut ExecAuxRowMark;

        *(*epqstate)
            .relsubs_rowmark
            .add((*(*earm).rowmark).rti.wrapping_sub(1) as usize) = earm;
    });

    /*
     * Initialize per-relation EPQ tuple states.  Result relations, if any,
     * get marked as blocked; others as not-fetched.
     */
    (*epqstate).relsubs_done = palloc_array::<bool>(rtsize as Size);
    (*epqstate).relsubs_blocked = palloc0_array::<bool>(rtsize as Size);

    foreach!(l, (*epqstate).resultRelations, {
        let rtindex: c_int = *lfirst_int(l);

        Assert!(rtindex > 0 && rtindex as Index <= rtsize);
        *(*epqstate)
            .relsubs_blocked
            .offset(rtindex.wrapping_sub(1) as isize) = true;
    });

    libc::memcpy(
        (*epqstate).relsubs_done as *mut c_void,
        (*epqstate).relsubs_blocked as *const c_void,
        (rtsize as Size).wrapping_mul(size_of::<bool>()),
    );

    /*
     * Initialize the private state information for all the nodes in the part
     * of the plan tree we need to run.  This opens files, allocates storage
     * and leaves us ready to start processing tuples.
     */
    (*epqstate).recheckplanstate = ExecInitNode(planTree, rcestate, 0);

    MemoryContextSwitchTo(oldcontext);
}

/*
 * EvalPlanQualEnd -- shut down at termination of parent plan state node,
 * or if we are done with the current EPQ child.
 *
 * This is a cut-down version of ExecutorEnd(); basically we want to do most
 * of the normal cleanup, but *not* close result relations (which we are
 * just sharing from the outer query).  We do, however, have to close any
 * result and trigger target relations that got opened, since those are not
 * shared.  (There probably shouldn't be any of the latter, but just in
 * case...)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EvalPlanQualEnd(epqstate: *mut EPQState) {
    let estate: *mut EState = (*epqstate).recheckestate;
    let rtsize: Index;
    let oldcontext: MemoryContext;
    let mut l: *mut ListCell;

    rtsize = (*(*epqstate).parentestate).es_range_table_size;

    /*
     * We may have a tuple table, even if EPQ wasn't started, because we allow
     * use of EvalPlanQualSlot() without calling EvalPlanQualBegin().
     */
    if (*epqstate).tuple_table != NIL {
        libc::memset(
            (*epqstate).relsubs_slot as *mut c_void,
            0,
            (rtsize as Size).wrapping_mul(size_of::<*mut TupleTableSlot>()),
        );
        ExecResetTupleTable((*epqstate).tuple_table, true);
        (*epqstate).tuple_table = NIL;
    }

    /* EPQ wasn't started, nothing further to do */
    if estate.is_null() {
        return;
    }

    oldcontext = MemoryContextSwitchTo((*estate).es_query_cxt);

    ExecEndNode((*epqstate).recheckplanstate);

    foreach!(l, (*estate).es_subplanstates, {
        let subplanstate: *mut PlanState = *lfirst(l) as *mut PlanState;

        ExecEndNode(subplanstate);
    });

    /* throw away the per-estate tuple table, some node may have used it */
    ExecResetTupleTable((*estate).es_tupleTable, false);

    /* Close any result and trigger target relations attached to this EState */
    ExecCloseResultRelations(estate);

    MemoryContextSwitchTo(oldcontext);

    /*
     * NULLify the partition directory before freeing the executor state.
     * Since EvalPlanQualStart() just borrowed the parent EState's directory,
     * we'd better leave it up to the parent to delete it.
     */
    (*estate).es_partition_directory = null_mut();

    FreeExecutorState(estate);

    /* Mark EPQState idle */
    (*epqstate).origslot = null_mut();
    (*epqstate).recheckestate = null_mut();
    (*epqstate).recheckplanstate = null_mut();
    (*epqstate).relsubs_rowmark = null_mut();
    (*epqstate).relsubs_done = null_mut();
    (*epqstate).relsubs_blocked = null_mut();
}
