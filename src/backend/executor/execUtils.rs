/*-------------------------------------------------------------------------
 *
 * execUtils.rs
 *	  miscellaneous executor utility routines
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/execUtils.rs
 *
 * Ported from execUtils.c.
 *
 *-------------------------------------------------------------------------
 */
/*
 * INTERFACE ROUTINES
 *		CreateExecutorState		Create/delete executor working state
 *		FreeExecutorState
 *		CreateExprContext
 *		CreateStandaloneExprContext
 *		FreeExprContext
 *		ReScanExprContext
 *
 *		ExecAssignExprContext	Common code for plan node init routines.
 *		etc
 *
 *		ExecOpenScanRelation	Common code for scan node init routines.
 *
 *		ExecInitRangeTable		Set up executor's range-table-related data.
 *
 *		ExecGetRangeTableRelation		Fetch Relation for a rangetable entry.
 *
 *		executor_errposition	Report syntactic position of an error.
 *
 *		RegisterExprContextCallback    Register function shutdown callback
 *		UnregisterExprContextCallback  Deregister function shutdown callback
 *
 *		GetAttributeByName		Runtime extraction of columns from tuples.
 *		GetAttributeByNum
 *
 *	 NOTES
 *		This file has traditionally been the place to stick misc.
 *		executor support stuff that doesn't really go anyplace else.
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(CreateExecutorState());
pg_check_decl!(FreeExecutorState(_));
pg_check_decl!(CreateExprContext(_));
pg_check_decl!(CreateWorkExprContext(_));
pg_check_decl!(CreateStandaloneExprContext());
pg_check_decl!(FreeExprContext(_, _));
pg_check_decl!(ReScanExprContext(_));
pg_check_decl!(MakePerTupleExprContext(_));
pg_check_decl!(ExecAssignExprContext(_, _));
pg_check_decl!(ExecGetResultType(_));
pg_check_decl!(ExecGetResultSlotOps(_, _));
pg_check_decl!(ExecGetCommonSlotOps(_, _));
pg_check_decl!(ExecGetCommonChildSlotOps(_));
pg_check_decl!(ExecAssignProjectionInfo(_, _));
pg_check_decl!(ExecConditionalAssignProjectionInfo(_, _, _));
pg_check_decl!(ExecAssignScanType(_, _));
pg_check_decl!(ExecCreateScanSlotFromOuterPlan(_, _, _));
pg_check_decl!(ExecRelationIsTargetRelation(_, _));
pg_check_decl!(ScanRelIsReadOnly(_));
pg_check_decl!(ExecOpenScanRelation(_, _, _));
pg_check_decl!(ExecInitRangeTable(_, _, _, _));
pg_check_decl!(ExecGetRangeTableRelation(_, _, _));
pg_check_decl!(ExecInitResultRelation(_, _, _));
pg_check_decl!(UpdateChangedParamSet(_, _));
pg_check_decl!(executor_errposition(_, _));
pg_check_decl!(RegisterExprContextCallback(_, _, _));
pg_check_decl!(UnregisterExprContextCallback(_, _, _));
pg_check_decl!(GetAttributeByName(_, _, _));
pg_check_decl!(GetAttributeByNum(_, _, _));
pg_check_decl!(ExecTargetListLength(_));
pg_check_decl!(ExecCleanTargetListLength(_));
pg_check_decl!(ExecGetTriggerOldSlot(_, _));
pg_check_decl!(ExecGetTriggerNewSlot(_, _));
pg_check_decl!(ExecGetReturningSlot(_, _));
pg_check_decl!(ExecGetAllNullSlot(_, _));
pg_check_decl!(ExecGetChildToRootMap(_));
pg_check_decl!(ExecGetRootToChildMap(_, _));
pg_check_decl!(ExecGetInsertedCols(_, _));
pg_check_decl!(ExecGetUpdatedCols(_, _));
pg_check_decl!(ExecGetExtraUpdatedCols(_, _));
pg_check_decl!(ExecGetAllUpdatedCols(_, _));
pg_check_decl!(ExecGetResultRelCheckAsUser(_, _));

/* ----------------------------------------------------------------
 *				 Executor state and memory management functions
 * ----------------------------------------------------------------
 */

/* ----------------
 *		CreateExecutorState
 *
 *		Create and initialize an EState node, which is the root of
 *		working storage for an entire Executor invocation.
 *
 * Principally, this creates the per-query memory context that will be
 * used to hold all working data that lives till the end of the query.
 * Note that the per-query context will become a child of the caller's
 * CurrentMemoryContext.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateExecutorState() -> *mut EState {
    let estate: *mut EState;
    let qcontext: MemoryContext;
    let oldcontext: MemoryContext;

    /*
     * Create the per-query context for this Executor run.
     */
    qcontext = AllocSetContextCreate(
        CurrentMemoryContext,
        c"ExecutorState",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /*
     * Make the EState node within the per-query context.  This way, we don't
     * need a separate pfree() operation for it at shutdown.
     */
    oldcontext = MemoryContextSwitchTo(qcontext);

    estate = makeNode::<EState>(T_EState);

    /*
     * Initialize all fields of the Executor State structure
     */
    (*estate).es_direction = ForwardScanDirection;
    (*estate).es_snapshot = InvalidSnapshot; /* caller must initialize this */
    (*estate).es_crosscheck_snapshot = InvalidSnapshot; /* no crosscheck */
    (*estate).es_range_table = NIL;
    (*estate).es_range_table_size = 0;
    (*estate).es_relations = null_mut();
    (*estate).es_rowmarks = null_mut();
    (*estate).es_rteperminfos = NIL;
    (*estate).es_plannedstmt = null_mut();
    (*estate).es_part_prune_infos = NIL;
    (*estate).es_part_prune_states = NIL;
    (*estate).es_part_prune_results = NIL;
    (*estate).es_unpruned_relids = null_mut();

    (*estate).es_junkFilter = null_mut();

    (*estate).es_output_cid = 0 as CommandId;

    (*estate).es_result_relations = null_mut();
    (*estate).es_opened_result_relations = NIL;
    (*estate).es_tuple_routing_result_relations = NIL;
    (*estate).es_trig_target_relations = NIL;

    (*estate).es_insert_pending_result_relations = NIL;
    (*estate).es_insert_pending_modifytables = NIL;

    (*estate).es_param_list_info = null_mut();
    (*estate).es_param_exec_vals = null_mut();

    (*estate).es_queryEnv = null_mut();

    (*estate).es_query_cxt = qcontext;

    (*estate).es_tupleTable = NIL;

    (*estate).es_processed = 0;
    (*estate).es_total_processed = 0;

    (*estate).es_top_eflags = 0;
    (*estate).es_instrument = 0;
    (*estate).es_finished = false;

    (*estate).es_exprcontexts = NIL;

    (*estate).es_subplanstates = NIL;

    (*estate).es_auxmodifytables = NIL;

    (*estate).es_per_tuple_exprcontext = null_mut();

    (*estate).es_sourceText = null_mut();

    (*estate).es_use_parallel_mode = false;
    (*estate).es_parallel_workers_to_launch = 0;
    (*estate).es_parallel_workers_launched = 0;

    (*estate).es_jit_flags = 0;
    (*estate).es_jit = null_mut();

    /*
     * Return the executor state structure
     */
    MemoryContextSwitchTo(oldcontext);

    estate
}

/* ----------------
 *		FreeExecutorState
 *
 *		Release an EState along with all remaining working storage.
 *
 * Note: this is not responsible for releasing non-memory resources, such as
 * open relations or buffer pins.  But it will shut down any still-active
 * ExprContexts within the EState and deallocate associated JITed expressions.
 * That is sufficient cleanup for situations where the EState has only been
 * used for expression evaluation, and not to run a complete Plan.
 *
 * This can be called in any memory context ... so long as it's not one
 * of the ones to be freed.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FreeExecutorState(estate: *mut EState) {
    /*
     * Shut down and free any remaining ExprContexts.  We do this explicitly
     * to ensure that any remaining shutdown callbacks get called (since they
     * might need to release resources that aren't simply memory within the
     * per-query memory context).
     */
    while !(*estate).es_exprcontexts.is_null() {
        /*
         * XXX: seems there ought to be a faster way to implement this than
         * repeated list_delete(), no?
         */
        FreeExprContext(
            *linitial((*estate).es_exprcontexts) as *mut ExprContext,
            true,
        );
        /* FreeExprContext removed the list link for us */
    }

    /* release JIT context, if allocated */
    if !(*estate).es_jit.is_null() {
        jit_release_context((*estate).es_jit);
        (*estate).es_jit = null_mut();
    }

    /* release partition directory, if allocated */
    if !(*estate).es_partition_directory.is_null() {
        DestroyPartitionDirectory((*estate).es_partition_directory);
        (*estate).es_partition_directory = null_mut();
    }

    /*
     * Free the per-query memory context, thereby releasing all working
     * memory, including the EState node itself.
     */
    MemoryContextDelete((*estate).es_query_cxt);
}

/*
 * Internal implementation for CreateExprContext() and CreateWorkExprContext()
 * that allows control over the AllocSet parameters.
 */
unsafe fn CreateExprContextInternal(
    estate: *mut EState,
    minContextSize: Size,
    initBlockSize: Size,
    maxBlockSize: Size,
) -> *mut ExprContext {
    let econtext: *mut ExprContext;
    let oldcontext: MemoryContext;

    /* Create the ExprContext node within the per-query memory context */
    oldcontext = MemoryContextSwitchTo((*estate).es_query_cxt);

    econtext = makeNode::<ExprContext>(T_ExprContext);

    /* Initialize fields of ExprContext */
    (*econtext).ecxt_scantuple = null_mut();
    (*econtext).ecxt_innertuple = null_mut();
    (*econtext).ecxt_outertuple = null_mut();

    (*econtext).ecxt_per_query_memory = (*estate).es_query_cxt;

    /*
     * Create working memory for expression evaluation in this context.
     */
    (*econtext).ecxt_per_tuple_memory = AllocSetContextCreate(
        (*estate).es_query_cxt,
        c"ExprContext",
        minContextSize,
        initBlockSize,
        maxBlockSize,
    );

    (*econtext).ecxt_param_exec_vals = (*estate).es_param_exec_vals;
    (*econtext).ecxt_param_list_info = (*estate).es_param_list_info;

    (*econtext).ecxt_aggvalues = null_mut();
    (*econtext).ecxt_aggnulls = null_mut();

    (*econtext).caseValue_datum = 0 as Datum;
    (*econtext).caseValue_isNull = true;

    (*econtext).domainValue_datum = 0 as Datum;
    (*econtext).domainValue_isNull = true;

    (*econtext).ecxt_estate = estate;

    (*econtext).ecxt_callbacks = null_mut();

    /*
     * Link the ExprContext into the EState to ensure it is shut down when the
     * EState is freed.  Because we use lcons(), shutdowns will occur in
     * reverse order of creation, which may not be essential but can't hurt.
     */
    (*estate).es_exprcontexts = lcons(econtext as *mut c_void, (*estate).es_exprcontexts);

    MemoryContextSwitchTo(oldcontext);

    econtext
}

/* ----------------
 *		CreateExprContext
 *
 *		Create a context for expression evaluation within an EState.
 *
 * An executor run may require multiple ExprContexts (we usually make one
 * for each Plan node, and a separate one for per-output-tuple processing
 * such as constraint checking).  Each ExprContext has its own "per-tuple"
 * memory context.
 *
 * Note we make no assumption about the caller's memory context.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateExprContext(estate: *mut EState) -> *mut ExprContext {
    CreateExprContextInternal(
        estate,
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    )
}

/* ----------------
 *		CreateWorkExprContext
 *
 * Like CreateExprContext, but specifies the AllocSet sizes to be reasonable
 * in proportion to work_mem. If the maximum block allocation size is too
 * large, it's easy to skip right past work_mem with a single allocation.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateWorkExprContext(estate: *mut EState) -> *mut ExprContext {
    let mut maxBlockSize: Size;

    /* work_mem * (Size) 1024 is computed in Size, as in the C */
    maxBlockSize = pg_prevpower2_size_t((work_mem as Size).wrapping_mul(1024 as Size) / 16);

    /* But no bigger than ALLOCSET_DEFAULT_MAXSIZE */
    maxBlockSize = Min(maxBlockSize, ALLOCSET_DEFAULT_MAXSIZE as Size);

    /* and no smaller than ALLOCSET_DEFAULT_INITSIZE */
    maxBlockSize = Max(maxBlockSize, ALLOCSET_DEFAULT_INITSIZE as Size);

    CreateExprContextInternal(
        estate,
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        maxBlockSize,
    )
}

/* ----------------
 *		CreateStandaloneExprContext
 *
 *		Create a context for standalone expression evaluation.
 *
 * An ExprContext made this way can be used for evaluation of expressions
 * that contain no Params, subplans, or Var references (it might work to
 * put tuple references into the scantuple field, but it seems unwise).
 *
 * The ExprContext struct is allocated in the caller's current memory
 * context, which also becomes its "per query" context.
 *
 * It is caller's responsibility to free the ExprContext when done,
 * or at least ensure that any shutdown callbacks have been called
 * (ReScanExprContext() is suitable).  Otherwise, non-memory resources
 * might be leaked.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateStandaloneExprContext() -> *mut ExprContext {
    let econtext: *mut ExprContext;

    /* Create the ExprContext node within the caller's memory context */
    econtext = makeNode::<ExprContext>(T_ExprContext);

    /* Initialize fields of ExprContext */
    (*econtext).ecxt_scantuple = null_mut();
    (*econtext).ecxt_innertuple = null_mut();
    (*econtext).ecxt_outertuple = null_mut();

    (*econtext).ecxt_per_query_memory = CurrentMemoryContext;

    /*
     * Create working memory for expression evaluation in this context.
     */
    (*econtext).ecxt_per_tuple_memory = AllocSetContextCreate(
        CurrentMemoryContext,
        c"ExprContext",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    (*econtext).ecxt_param_exec_vals = null_mut();
    (*econtext).ecxt_param_list_info = null_mut();

    (*econtext).ecxt_aggvalues = null_mut();
    (*econtext).ecxt_aggnulls = null_mut();

    (*econtext).caseValue_datum = 0 as Datum;
    (*econtext).caseValue_isNull = true;

    (*econtext).domainValue_datum = 0 as Datum;
    (*econtext).domainValue_isNull = true;

    (*econtext).ecxt_estate = null_mut();

    (*econtext).ecxt_callbacks = null_mut();

    econtext
}

/* ----------------
 *		FreeExprContext
 *
 *		Free an expression context, including calling any remaining
 *		shutdown callbacks.
 *
 * Since we free the temporary context used for expression evaluation,
 * any previously computed pass-by-reference expression result will go away!
 *
 * If isCommit is false, we are being called in error cleanup, and should
 * not call callbacks but only release memory.  (It might be better to call
 * the callbacks and pass the isCommit flag to them, but that would require
 * more invasive code changes than currently seems justified.)
 *
 * Note we make no assumption about the caller's memory context.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FreeExprContext(econtext: *mut ExprContext, isCommit: bool) {
    let estate: *mut EState;

    /* Call any registered callbacks */
    ShutdownExprContext(econtext, isCommit);
    /* And clean up the memory used */
    MemoryContextDelete((*econtext).ecxt_per_tuple_memory);
    /* Unlink self from owning EState, if any */
    estate = (*econtext).ecxt_estate;
    if !estate.is_null() {
        (*estate).es_exprcontexts =
            list_delete_ptr((*estate).es_exprcontexts, econtext as *mut c_void);
    }
    /* And delete the ExprContext node */
    pfree(econtext as *mut c_void);
}

/*
 * ReScanExprContext
 *
 *		Reset an expression context in preparation for a rescan of its
 *		plan node.  This requires calling any registered shutdown callbacks,
 *		since any partially complete set-returning-functions must be canceled.
 *
 * Note we make no assumption about the caller's memory context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReScanExprContext(econtext: *mut ExprContext) {
    /* Call any registered callbacks */
    ShutdownExprContext(econtext, true);
    /* And clean up the memory used */
    MemoryContextReset((*econtext).ecxt_per_tuple_memory);
}

/*
 * Build a per-output-tuple ExprContext for an EState.
 *
 * This is normally invoked via GetPerTupleExprContext() macro,
 * not directly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MakePerTupleExprContext(estate: *mut EState) -> *mut ExprContext {
    if (*estate).es_per_tuple_exprcontext.is_null() {
        (*estate).es_per_tuple_exprcontext = CreateExprContext(estate);
    }

    (*estate).es_per_tuple_exprcontext
}

/* ----------------------------------------------------------------
 *				 miscellaneous node-init support functions
 *
 * Note: all of these are expected to be called with CurrentMemoryContext
 * equal to the per-query memory context.
 * ----------------------------------------------------------------
 */

/* ----------------
 *		ExecAssignExprContext
 *
 *		This initializes the ps_ExprContext field.  It is only necessary
 *		to do this for nodes which use ExecQual or ExecProject
 *		because those routines require an econtext. Other nodes that
 *		don't have to evaluate expressions don't need to do this.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAssignExprContext(estate: *mut EState, planstate: *mut PlanState) {
    (*planstate).ps_ExprContext = CreateExprContext(estate);
}

/* ----------------
 *		ExecGetResultType
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetResultType(planstate: *mut PlanState) -> TupleDesc {
    (*planstate).ps_ResultTupleDesc
}

/*
 * ExecGetResultSlotOps - information about node's type of result slot
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetResultSlotOps(
    planstate: *mut PlanState,
    isfixed: *mut bool,
) -> *const TupleTableSlotOps {
    if (*planstate).resultopsset && !(*planstate).resultops.is_null() {
        if !isfixed.is_null() {
            *isfixed = (*planstate).resultopsfixed;
        }
        return (*planstate).resultops;
    }

    if !isfixed.is_null() {
        if (*planstate).resultopsset {
            *isfixed = (*planstate).resultopsfixed;
        } else if !(*planstate).ps_ResultTupleSlot.is_null() {
            *isfixed = TTS_FIXED((*planstate).ps_ResultTupleSlot);
        } else {
            *isfixed = false;
        }
    }

    if (*planstate).ps_ResultTupleSlot.is_null() {
        return &raw const TTSOpsVirtual;
    }

    (*(*planstate).ps_ResultTupleSlot).tts_ops
}

/*
 * ExecGetCommonSlotOps - identify common result slot type, if any
 *
 * If all the given PlanState nodes return the same fixed tuple slot type,
 * return the slot ops struct for that slot type.  Else, return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetCommonSlotOps(
    planstates: *mut *mut PlanState,
    nplans: c_int,
) -> *const TupleTableSlotOps {
    let result: *const TupleTableSlotOps;
    let mut isfixed: bool = false;

    if nplans <= 0 {
        return core::ptr::null();
    }
    result = ExecGetResultSlotOps(*planstates.offset(0), &raw mut isfixed);
    if !isfixed {
        return core::ptr::null();
    }
    let mut i: c_int = 1;
    while i < nplans {
        let thisops: *const TupleTableSlotOps;

        thisops = ExecGetResultSlotOps(*planstates.offset(i as isize), &raw mut isfixed);
        if !isfixed {
            return core::ptr::null();
        }
        if result != thisops {
            return core::ptr::null();
        }
        i += 1;
    }
    result
}

/*
 * ExecGetCommonChildSlotOps - as above, for the PlanState's standard children
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetCommonChildSlotOps(ps: *mut PlanState) -> *const TupleTableSlotOps {
    let mut planstates: [*mut PlanState; 2] = [null_mut(); 2];

    planstates[0] = outerPlanState(ps);
    planstates[1] = innerPlanState(ps);
    ExecGetCommonSlotOps(planstates.as_mut_ptr(), 2)
}

/* ----------------
 *		ExecAssignProjectionInfo
 *
 * forms the projection information from the node's targetlist
 *
 * Notes for inputDesc are same as for ExecBuildProjectionInfo: supply it
 * for a relation-scan node, can pass NULL for upper-level nodes
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAssignProjectionInfo(planstate: *mut PlanState, inputDesc: TupleDesc) {
    (*planstate).ps_ProjInfo = ExecBuildProjectionInfo(
        (*(*planstate).plan).targetlist,
        (*planstate).ps_ExprContext,
        (*planstate).ps_ResultTupleSlot,
        planstate,
        inputDesc,
    );
}

/* ----------------
 *		ExecConditionalAssignProjectionInfo
 *
 * as ExecAssignProjectionInfo, but store NULL rather than building projection
 * info if no projection is required
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecConditionalAssignProjectionInfo(
    planstate: *mut PlanState,
    inputDesc: TupleDesc,
    varno: c_int,
) {
    if tlist_matches_tupdesc(planstate, (*(*planstate).plan).targetlist, varno, inputDesc) {
        (*planstate).ps_ProjInfo = null_mut();
        (*planstate).resultopsset = (*planstate).scanopsset;
        (*planstate).resultopsfixed = (*planstate).scanopsfixed;
        (*planstate).resultops = (*planstate).scanops;
    } else {
        if (*planstate).ps_ResultTupleSlot.is_null() {
            ExecInitResultSlot(planstate, &raw const TTSOpsVirtual);
            (*planstate).resultops = &raw const TTSOpsVirtual;
            (*planstate).resultopsfixed = true;
            (*planstate).resultopsset = true;
        }
        ExecAssignProjectionInfo(planstate, inputDesc);
    }
}

#[allow(unused_variables)]
unsafe fn tlist_matches_tupdesc(
    ps: *mut PlanState,
    tlist: *mut List,
    varno: c_int,
    tupdesc: TupleDesc,
) -> bool {
    let numattrs: c_int = (*tupdesc).natts;
    let mut attrno: c_int;
    let mut tlist_item: *mut ListCell = list_head(tlist);

    /* Check the tlist attributes */
    attrno = 1;
    while attrno <= numattrs {
        let att_tup: Form_pg_attribute = TupleDescAttr(tupdesc, attrno - 1);
        let var: *mut Var;

        if tlist_item.is_null() {
            return false; /* tlist too short */
        }
        var = (*(*lfirst(tlist_item) as *mut TargetEntry)).expr as *mut Var;
        if var.is_null() || !IsA(var, T_Var) {
            return false; /* tlist item not a Var */
        }
        /* if these Asserts fail, planner messed up */
        Assert!((*var).varno == varno);
        Assert!((*var).varlevelsup == 0);
        if (*var).varattno as c_int != attrno {
            return false; /* out of order */
        }
        if (*att_tup).attisdropped {
            return false; /* table contains dropped columns */
        }
        if (*att_tup).atthasmissing {
            return false; /* table contains cols with missing values */
        }

        /*
         * Note: usually the Var's type should match the tupdesc exactly, but
         * in situations involving unions of columns that have different
         * typmods, the Var may have come from above the union and hence have
         * typmod -1.  This is a legitimate situation since the Var still
         * describes the column, just not as exactly as the tupdesc does. We
         * could change the planner to prevent it, but it'd then insert
         * projection steps just to convert from specific typmod to typmod -1,
         * which is pretty silly.
         */
        if (*var).vartype != (*att_tup).atttypid
            || ((*var).vartypmod != (*att_tup).atttypmod && (*var).vartypmod != -1)
        {
            return false; /* type mismatch */
        }

        tlist_item = lnext(tlist, tlist_item);
        attrno += 1;
    }

    if !tlist_item.is_null() {
        return false; /* tlist too long */
    }

    true
}

/* ----------------------------------------------------------------
 *				  Scan node support
 * ----------------------------------------------------------------
 */

/* ----------------
 *		ExecAssignScanType
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAssignScanType(scanstate: *mut ScanState, tupDesc: TupleDesc) {
    let slot: *mut TupleTableSlot = (*scanstate).ss_ScanTupleSlot;

    ExecSetSlotDescriptor(slot, tupDesc);
}

/* ----------------
 *		ExecCreateScanSlotFromOuterPlan
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCreateScanSlotFromOuterPlan(
    estate: *mut EState,
    scanstate: *mut ScanState,
    tts_ops: *const TupleTableSlotOps,
) {
    let outerPlan: *mut PlanState;
    let tupDesc: TupleDesc;

    outerPlan = outerPlanState(scanstate);
    tupDesc = ExecGetResultType(outerPlan);

    ExecInitScanTupleSlot(estate, scanstate, tupDesc, tts_ops, 0);
}

/* ----------------------------------------------------------------
 *		ExecRelationIsTargetRelation
 *
 *		Detect whether a relation (identified by rangetable index)
 *		is one of the target relations of the query.
 *
 * Note: This is currently no longer used in core.  We keep it around
 * because FDWs may wish to use it to determine if their foreign table
 * is a target relation.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecRelationIsTargetRelation(
    estate: *mut EState,
    scanrelid: Index,
) -> bool {
    bms_is_member(
        scanrelid as c_int,
        (*(*estate).es_plannedstmt).resultRelationRelids,
    )
}

/*
 * Return true if the scan node's relation is not modified by the query.
 *
 * This is not perfectly accurate. INSERT ... SELECT from the same table does
 * not add the scan relation to resultRelationRelids, so it will be reported
 * as read-only even though the query modifies it.
 *
 * Conversely, when any relation in the query has a modifying row mark, all
 * other relations get a ROW_MARK_REFERENCE, causing them to be reported as
 * not read-only even though they may be.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ScanRelIsReadOnly(ss: *mut ScanState) -> bool {
    let scanrelid: Index = (*((*ss).ps.plan as *mut Scan)).scanrelid;
    let pstmt: *mut PlannedStmt = (*(*ss).ps.state).es_plannedstmt;

    !bms_is_member(scanrelid as c_int, (*pstmt).resultRelationRelids)
        && !bms_is_member(scanrelid as c_int, (*pstmt).rowMarkRelids)
}

/* ----------------------------------------------------------------
 *		ExecOpenScanRelation
 *
 *		Open the heap relation to be scanned by a base-level scan plan node.
 *		This should be called during the node's ExecInit routine.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecOpenScanRelation(
    estate: *mut EState,
    scanrelid: Index,
    eflags: c_int,
) -> Relation {
    pg_func!(ExecOpenScanRelation);
    let rel: Relation;

    /* Open the relation. */
    rel = ExecGetRangeTableRelation(estate, scanrelid, false);

    /*
     * Complain if we're attempting a scan of an unscannable relation, except
     * when the query won't actually be run.  This is a slightly klugy place
     * to do this, perhaps, but there is no better place.
     */
    if (eflags & (EXEC_FLAG_EXPLAIN_ONLY | EXEC_FLAG_WITH_NO_DATA)) == 0
        && !RelationIsScannable(rel)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "materialized view \"%s\" has not been populated",
                RelationGetRelationName(rel)
            ),
            errhint!("Use the REFRESH MATERIALIZED VIEW command.")
        );
    }

    rel
}

/*
 * ExecInitRangeTable
 *		Set up executor's range-table-related data
 *
 * In addition to the range table proper, initialize arrays that are
 * indexed by rangetable index.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitRangeTable(
    estate: *mut EState,
    rangeTable: *mut List,
    permInfos: *mut List,
    unpruned_relids: *mut Bitmapset,
) {
    /* Remember the range table List as-is */
    (*estate).es_range_table = rangeTable;

    /* ... and the RTEPermissionInfo List too */
    (*estate).es_rteperminfos = permInfos;

    /* Set size of associated arrays */
    (*estate).es_range_table_size = list_length(rangeTable) as Index;

    /*
     * Initialize the bitmapset of RT indexes (es_unpruned_relids)
     * representing relations that will be scanned during execution. This set
     * is initially populated by the caller and may be extended later by
     * ExecDoInitialPruning() to include RT indexes of unpruned leaf
     * partitions.
     */
    (*estate).es_unpruned_relids = unpruned_relids;

    /*
     * Allocate an array to store an open Relation corresponding to each
     * rangetable entry, and initialize entries to NULL.  Relations are opened
     * and stored here as needed.
     */
    (*estate).es_relations =
        palloc0(((*estate).es_range_table_size as Size).wrapping_mul(size_of::<Relation>()))
            as *mut Relation;

    /*
     * es_result_relations and es_rowmarks are also parallel to
     * es_range_table, but are allocated only if needed.
     */
    (*estate).es_result_relations = null_mut();
    (*estate).es_rowmarks = null_mut();
}

/*
 * ExecGetRangeTableRelation
 *		Open the Relation for a range table entry, if not already done
 *
 * The Relations will be closed in ExecEndPlan().
 *
 * If isResultRel is true, the relation is being used as a result relation.
 * Such a relation might have been pruned, which is OK for result relations,
 * but not for scan relations; see the details in ExecInitModifyTable(). If
 * isResultRel is false, the caller must ensure that 'rti' refers to an
 * unpruned relation (i.e., it is a member of estate->es_unpruned_relids)
 * before calling this function. Attempting to open a pruned relation for
 * scanning will result in an error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetRangeTableRelation(
    estate: *mut EState,
    rti: Index,
    isResultRel: bool,
) -> Relation {
    pg_func!(ExecGetRangeTableRelation);
    let mut rel: Relation;

    Assert!(rti > 0 && rti <= (*estate).es_range_table_size);

    if !isResultRel && !bms_is_member(rti as c_int, (*estate).es_unpruned_relids) {
        elog!(ERROR, "trying to open a pruned relation");
    }

    /* rti - 1 is computed in Index (unsigned int), as in the C */
    rel = *(*estate).es_relations.add(rti.wrapping_sub(1) as usize);
    if rel.is_null() {
        /* First time through, so open the relation */
        let rte: *mut RangeTblEntry = exec_rt_fetch(rti, estate);

        Assert!((*rte).rtekind == RTE_RELATION);

        if !IsParallelWorker() {
            /*
             * In a normal query, we should already have the appropriate lock,
             * but verify that through an Assert.  Since there's already an
             * Assert inside table_open that insists on holding some lock, it
             * seems sufficient to check this only when rellockmode is higher
             * than the minimum.
             */
            rel = table_open((*rte).relid, NoLock as LOCKMODE);
            Assert!(
                (*rte).rellockmode == AccessShareLock as c_int
                    || CheckRelationLockedByMe(rel, (*rte).rellockmode, false)
            );
        } else {
            /*
             * If we are a parallel worker, we need to obtain our own local
             * lock on the relation.  This ensures sane behavior in case the
             * parent process exits before we do.
             */
            rel = table_open((*rte).relid, (*rte).rellockmode);
        }

        *(*estate).es_relations.add(rti.wrapping_sub(1) as usize) = rel;
    }

    rel
}

/*
 * ExecInitResultRelation
 *		Open relation given by the passed-in RT index and fill its
 *		ResultRelInfo node
 *
 * Here, we also save the ResultRelInfo in estate->es_result_relations array
 * such that it can be accessed later using the RT index.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitResultRelation(
    estate: *mut EState,
    resultRelInfo: *mut ResultRelInfo,
    rti: Index,
) {
    let resultRelationDesc: Relation;

    resultRelationDesc = ExecGetRangeTableRelation(estate, rti, true);
    InitResultRelInfo(
        resultRelInfo,
        resultRelationDesc,
        rti,
        null_mut(),
        (*estate).es_instrument,
    );

    if (*estate).es_result_relations.is_null() {
        (*estate).es_result_relations = palloc0(
            ((*estate).es_range_table_size as Size).wrapping_mul(size_of::<*mut ResultRelInfo>()),
        ) as *mut *mut ResultRelInfo;
    }
    /* rti - 1 is computed in Index (unsigned int), as in the C */
    *(*estate)
        .es_result_relations
        .add(rti.wrapping_sub(1) as usize) = resultRelInfo;

    /*
     * Saving in the list allows to avoid needlessly traversing the whole
     * array when only a few of its entries are possibly non-NULL.
     */
    (*estate).es_opened_result_relations = lappend(
        (*estate).es_opened_result_relations,
        resultRelInfo as *mut c_void,
    );
}

/*
 * UpdateChangedParamSet
 *		Add changed parameters to a plan node's chgParam set
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UpdateChangedParamSet(node: *mut PlanState, newchg: *mut Bitmapset) {
    let parmset: *mut Bitmapset;

    /*
     * The plan node only depends on params listed in its allParam set. Don't
     * include anything else into its chgParam set.
     */
    parmset = bms_intersect((*(*node).plan).allParam, newchg);
    (*node).chgParam = bms_join((*node).chgParam, parmset);
}

/*
 * executor_errposition
 *		Report an execution-time cursor position, if possible.
 *
 * This is expected to be used within an ereport() call.  The return value
 * is a dummy (always 0, in fact).
 *
 * The locations stored in parsetrees are byte offsets into the source string.
 * We have to convert them to 1-based character indexes for reporting to
 * clients.  (We do things this way to avoid unnecessary overhead in the
 * normal non-error case: computing character indexes would be much more
 * expensive than storing token offsets.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn executor_errposition(estate: *mut EState, location: c_int) -> c_int {
    let pos: c_int;

    /* No-op if location was not provided */
    if location < 0 {
        return 0;
    }
    /* Can't do anything if source text is not available */
    if estate.is_null() || (*estate).es_sourceText.is_null() {
        return 0;
    }
    /* Convert offset to character number */
    pos = pg_mbstrlen_with_len((*estate).es_sourceText, location).wrapping_add(1);
    /* And pass it to the ereport mechanism */
    errposition(pos)
}

/*
 * Register a shutdown callback in an ExprContext.
 *
 * Shutdown callbacks will be called (in reverse order of registration)
 * when the ExprContext is deleted or rescanned.  This provides a hook
 * for functions called in the context to do any cleanup needed --- it's
 * particularly useful for functions returning sets.  Note that the
 * callback will *not* be called in the event that execution is aborted
 * by an error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RegisterExprContextCallback(
    econtext: *mut ExprContext,
    function: ExprContextCallbackFunction,
    arg: Datum,
) {
    let ecxt_callback: *mut ExprContext_CB;

    /* Save the info in appropriate memory context */
    ecxt_callback = MemoryContextAlloc(
        (*econtext).ecxt_per_query_memory,
        size_of::<ExprContext_CB>(),
    ) as *mut ExprContext_CB;

    (*ecxt_callback).function = function;
    (*ecxt_callback).arg = arg;

    /* link to front of list for appropriate execution order */
    (*ecxt_callback).next = (*econtext).ecxt_callbacks;
    (*econtext).ecxt_callbacks = ecxt_callback;
}

/*
 * Deregister a shutdown callback in an ExprContext.
 *
 * Any list entries matching the function and arg will be removed.
 * This can be used if it's no longer necessary to call the callback.
 */
#[unsafe(no_mangle)]
#[allow(unpredictable_function_pointer_comparisons)]
pub unsafe extern "C" fn UnregisterExprContextCallback(
    econtext: *mut ExprContext,
    function: ExprContextCallbackFunction,
    arg: Datum,
) {
    let mut prev_callback: *mut *mut ExprContext_CB;
    let mut ecxt_callback: *mut ExprContext_CB;

    prev_callback = &raw mut (*econtext).ecxt_callbacks;

    loop {
        ecxt_callback = *prev_callback;
        if ecxt_callback.is_null() {
            break;
        }
        if (*ecxt_callback).function == function && (*ecxt_callback).arg == arg {
            *prev_callback = (*ecxt_callback).next;
            pfree(ecxt_callback as *mut c_void);
        } else {
            prev_callback = &raw mut (*ecxt_callback).next;
        }
    }
}

/*
 * Call all the shutdown callbacks registered in an ExprContext.
 *
 * The callback list is emptied (important in case this is only a rescan
 * reset, and not deletion of the ExprContext).
 *
 * If isCommit is false, just clean the callback list but don't call 'em.
 * (See comment for FreeExprContext.)
 */
unsafe fn ShutdownExprContext(econtext: *mut ExprContext, isCommit: bool) {
    let mut ecxt_callback: *mut ExprContext_CB;
    let oldcontext: MemoryContext;

    /* Fast path in normal case where there's nothing to do. */
    if (*econtext).ecxt_callbacks.is_null() {
        return;
    }

    /*
     * Call the callbacks in econtext's per-tuple context.  This ensures that
     * any memory they might leak will get cleaned up.
     */
    oldcontext = MemoryContextSwitchTo((*econtext).ecxt_per_tuple_memory);

    /*
     * Call each callback function in reverse registration order.
     */
    loop {
        ecxt_callback = (*econtext).ecxt_callbacks;
        if ecxt_callback.is_null() {
            break;
        }
        (*econtext).ecxt_callbacks = (*ecxt_callback).next;
        if isCommit {
            (*ecxt_callback).function.unwrap_unchecked()((*ecxt_callback).arg);
        }
        pfree(ecxt_callback as *mut c_void);
    }

    MemoryContextSwitchTo(oldcontext);
}

/*
 *		GetAttributeByName
 *		GetAttributeByNum
 *
 *		These functions return the value of the requested attribute
 *		out of the given tuple Datum.
 *		C functions which take a tuple as an argument are expected
 *		to use these.  Ex: overpaid(EMP) might call GetAttributeByNum().
 *		Note: these are actually rather slow because they do a typcache
 *		lookup on each call.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetAttributeByName(
    tuple: HeapTupleHeader,
    attname: *const c_char,
    isNull: *mut bool,
) -> Datum {
    pg_func!(GetAttributeByName);
    let mut attrno: AttrNumber;
    let result: Datum;
    let tupType: Oid;
    let tupTypmod: int32;
    let tupDesc: TupleDesc;
    let mut tmptup = MaybeUninit::<HeapTupleData>::uninit();
    let tmptup: *mut HeapTupleData = tmptup.as_mut_ptr();
    let mut i: c_int;

    if attname.is_null() {
        elog!(ERROR, "invalid attribute name");
    }

    if isNull.is_null() {
        elog!(ERROR, "a NULL isNull pointer was passed");
    }

    if tuple.is_null() {
        /* Kinda bogus but compatible with old behavior... */
        *isNull = true;
        return 0 as Datum;
    }

    tupType = HeapTupleHeaderGetTypeId(tuple);
    tupTypmod = HeapTupleHeaderGetTypMod(tuple);
    tupDesc = lookup_rowtype_tupdesc(tupType, tupTypmod);

    attrno = InvalidAttrNumber as AttrNumber;
    i = 0;
    while i < (*tupDesc).natts {
        let att: Form_pg_attribute = TupleDescAttr(tupDesc, i);

        if namestrcmp(&raw mut (*att).attname, attname) == 0 {
            attrno = (*att).attnum;
            break;
        }
        i += 1;
    }

    if attrno as c_int == InvalidAttrNumber {
        elog!(ERROR, "attribute \"%s\" does not exist", attname);
    }

    /*
     * heap_getattr needs a HeapTuple not a bare HeapTupleHeader.  We set all
     * the fields in the struct just in case user tries to inspect system
     * columns.
     */
    (*tmptup).t_len = HeapTupleHeaderGetDatumLength(tuple);
    ItemPointerSetInvalid(&raw mut (*tmptup).t_self);
    (*tmptup).t_tableOid = InvalidOid;
    (*tmptup).t_data = tuple;

    result = heap_getattr(tmptup, attrno as c_int, tupDesc, isNull);

    ReleaseTupleDesc(tupDesc);

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetAttributeByNum(
    tuple: HeapTupleHeader,
    attrno: AttrNumber,
    isNull: *mut bool,
) -> Datum {
    pg_func!(GetAttributeByNum);
    let result: Datum;
    let tupType: Oid;
    let tupTypmod: int32;
    let tupDesc: TupleDesc;
    let mut tmptup = MaybeUninit::<HeapTupleData>::uninit();
    let tmptup: *mut HeapTupleData = tmptup.as_mut_ptr();

    if !AttributeNumberIsValid(attrno) {
        elog!(ERROR, "invalid attribute number %d", attrno as c_int);
    }

    if isNull.is_null() {
        elog!(ERROR, "a NULL isNull pointer was passed");
    }

    if tuple.is_null() {
        /* Kinda bogus but compatible with old behavior... */
        *isNull = true;
        return 0 as Datum;
    }

    tupType = HeapTupleHeaderGetTypeId(tuple);
    tupTypmod = HeapTupleHeaderGetTypMod(tuple);
    tupDesc = lookup_rowtype_tupdesc(tupType, tupTypmod);

    /*
     * heap_getattr needs a HeapTuple not a bare HeapTupleHeader.  We set all
     * the fields in the struct just in case user tries to inspect system
     * columns.
     */
    (*tmptup).t_len = HeapTupleHeaderGetDatumLength(tuple);
    ItemPointerSetInvalid(&raw mut (*tmptup).t_self);
    (*tmptup).t_tableOid = InvalidOid;
    (*tmptup).t_data = tuple;

    result = heap_getattr(tmptup, attrno as c_int, tupDesc, isNull);

    ReleaseTupleDesc(tupDesc);

    result
}

/*
 * Number of items in a tlist (including any resjunk items!)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecTargetListLength(targetlist: *mut List) -> c_int {
    /* This used to be more complex, but fjoins are dead */
    list_length(targetlist)
}

/*
 * Number of items in a tlist, not including any resjunk items
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCleanTargetListLength(targetlist: *mut List) -> c_int {
    let mut len: c_int = 0;
    let mut tl: *mut ListCell;

    foreach!(tl, targetlist, {
        let curTle: *mut TargetEntry = lfirst_node::<TargetEntry>(T_TargetEntry, tl);

        if !(*curTle).resjunk {
            len += 1;
        }
    });
    len
}

/*
 * Return a relInfo's tuple slot for a trigger's OLD tuples.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetTriggerOldSlot(
    estate: *mut EState,
    relInfo: *mut ResultRelInfo,
) -> *mut TupleTableSlot {
    if (*relInfo).ri_TrigOldSlot.is_null() {
        let rel: Relation = (*relInfo).ri_RelationDesc;
        let oldcontext: MemoryContext = MemoryContextSwitchTo((*estate).es_query_cxt);

        (*relInfo).ri_TrigOldSlot =
            ExecInitExtraTupleSlot(estate, RelationGetDescr(rel), table_slot_callbacks(rel));

        MemoryContextSwitchTo(oldcontext);
    }

    (*relInfo).ri_TrigOldSlot
}

/*
 * Return a relInfo's tuple slot for a trigger's NEW tuples.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetTriggerNewSlot(
    estate: *mut EState,
    relInfo: *mut ResultRelInfo,
) -> *mut TupleTableSlot {
    if (*relInfo).ri_TrigNewSlot.is_null() {
        let rel: Relation = (*relInfo).ri_RelationDesc;
        let oldcontext: MemoryContext = MemoryContextSwitchTo((*estate).es_query_cxt);

        (*relInfo).ri_TrigNewSlot =
            ExecInitExtraTupleSlot(estate, RelationGetDescr(rel), table_slot_callbacks(rel));

        MemoryContextSwitchTo(oldcontext);
    }

    (*relInfo).ri_TrigNewSlot
}

/*
 * Return a relInfo's tuple slot for processing returning tuples.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetReturningSlot(
    estate: *mut EState,
    relInfo: *mut ResultRelInfo,
) -> *mut TupleTableSlot {
    if (*relInfo).ri_ReturningSlot.is_null() {
        let rel: Relation = (*relInfo).ri_RelationDesc;
        let oldcontext: MemoryContext = MemoryContextSwitchTo((*estate).es_query_cxt);

        (*relInfo).ri_ReturningSlot =
            ExecInitExtraTupleSlot(estate, RelationGetDescr(rel), table_slot_callbacks(rel));

        MemoryContextSwitchTo(oldcontext);
    }

    (*relInfo).ri_ReturningSlot
}

/*
 * Return a relInfo's all-NULL tuple slot for processing returning tuples.
 *
 * Note: this slot is intentionally filled with NULLs in every column, and
 * should be considered read-only --- the caller must not update it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetAllNullSlot(
    estate: *mut EState,
    relInfo: *mut ResultRelInfo,
) -> *mut TupleTableSlot {
    if (*relInfo).ri_AllNullSlot.is_null() {
        let rel: Relation = (*relInfo).ri_RelationDesc;
        let oldcontext: MemoryContext = MemoryContextSwitchTo((*estate).es_query_cxt);
        let slot: *mut TupleTableSlot;

        slot = ExecInitExtraTupleSlot(estate, RelationGetDescr(rel), table_slot_callbacks(rel));
        ExecStoreAllNullTuple(slot);

        (*relInfo).ri_AllNullSlot = slot;

        MemoryContextSwitchTo(oldcontext);
    }

    (*relInfo).ri_AllNullSlot
}

/*
 * Return the map needed to convert given child result relation's tuples to
 * the rowtype of the query's main target ("root") relation.  Note that a
 * NULL result is valid and means that no conversion is needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetChildToRootMap(
    resultRelInfo: *mut ResultRelInfo,
) -> *mut TupleConversionMap {
    /* If we didn't already do so, compute the map for this child. */
    if !(*resultRelInfo).ri_ChildToRootMapValid {
        let rootRelInfo: *mut ResultRelInfo = (*resultRelInfo).ri_RootResultRelInfo;

        if !rootRelInfo.is_null() {
            (*resultRelInfo).ri_ChildToRootMap = convert_tuples_by_name(
                RelationGetDescr((*resultRelInfo).ri_RelationDesc),
                RelationGetDescr((*rootRelInfo).ri_RelationDesc),
            );
        } else {
            /* this isn't a child result rel */
            (*resultRelInfo).ri_ChildToRootMap = null_mut();
        }

        (*resultRelInfo).ri_ChildToRootMapValid = true;
    }

    (*resultRelInfo).ri_ChildToRootMap
}

/*
 * Returns the map needed to convert given root result relation's tuples to
 * the rowtype of the given child relation.  Note that a NULL result is valid
 * and means that no conversion is needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetRootToChildMap(
    resultRelInfo: *mut ResultRelInfo,
    estate: *mut EState,
) -> *mut TupleConversionMap {
    /* Mustn't get called for a non-child result relation. */
    Assert!(!(*resultRelInfo).ri_RootResultRelInfo.is_null());

    /* If we didn't already do so, compute the map for this child. */
    if !(*resultRelInfo).ri_RootToChildMapValid {
        let rootRelInfo: *mut ResultRelInfo = (*resultRelInfo).ri_RootResultRelInfo;
        let indesc: TupleDesc = RelationGetDescr((*rootRelInfo).ri_RelationDesc);
        let outdesc: TupleDesc = RelationGetDescr((*resultRelInfo).ri_RelationDesc);
        let childrel: Relation = (*resultRelInfo).ri_RelationDesc;
        let attrMap: *mut AttrMap;
        let oldcontext: MemoryContext;

        /*
         * When this child table is not a partition (!relispartition), it may
         * have columns that are not present in the root table, which we ask
         * to ignore by passing true for missing_ok.
         */
        oldcontext = MemoryContextSwitchTo((*estate).es_query_cxt);
        attrMap =
            build_attrmap_by_name_if_req(indesc, outdesc, !(*(*childrel).rd_rel).relispartition);
        if !attrMap.is_null() {
            (*resultRelInfo).ri_RootToChildMap =
                convert_tuples_by_name_attrmap(indesc, outdesc, attrMap);
        }
        MemoryContextSwitchTo(oldcontext);
        (*resultRelInfo).ri_RootToChildMapValid = true;
    }

    (*resultRelInfo).ri_RootToChildMap
}

/* Return a bitmap representing columns being inserted */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetInsertedCols(
    relinfo: *mut ResultRelInfo,
    estate: *mut EState,
) -> *mut Bitmapset {
    let perminfo: *mut RTEPermissionInfo = GetResultRTEPermissionInfo(relinfo, estate);

    if perminfo.is_null() {
        return null_mut();
    }

    /* Map the columns to child's attribute numbers if needed. */
    if !(*relinfo).ri_RootResultRelInfo.is_null() {
        let map: *mut TupleConversionMap = ExecGetRootToChildMap(relinfo, estate);

        if !map.is_null() {
            return execute_attr_map_cols((*map).attrMap, (*perminfo).insertedCols);
        }
    }

    (*perminfo).insertedCols
}

/* Return a bitmap representing columns being updated */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetUpdatedCols(
    relinfo: *mut ResultRelInfo,
    estate: *mut EState,
) -> *mut Bitmapset {
    let perminfo: *mut RTEPermissionInfo = GetResultRTEPermissionInfo(relinfo, estate);

    if perminfo.is_null() {
        return null_mut();
    }

    /* Map the columns to child's attribute numbers if needed. */
    if !(*relinfo).ri_RootResultRelInfo.is_null() {
        let map: *mut TupleConversionMap = ExecGetRootToChildMap(relinfo, estate);

        if !map.is_null() {
            return execute_attr_map_cols((*map).attrMap, (*perminfo).updatedCols);
        }
    }

    (*perminfo).updatedCols
}

/* Return a bitmap representing generated columns being updated */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetExtraUpdatedCols(
    relinfo: *mut ResultRelInfo,
    estate: *mut EState,
) -> *mut Bitmapset {
    /* Compute the info if we didn't already */
    if !(*relinfo).ri_extraUpdatedCols_valid {
        ExecInitGenerated(relinfo, estate, CMD_UPDATE);
    }
    (*relinfo).ri_extraUpdatedCols
}

/*
 * Return columns being updated, including generated columns
 *
 * The bitmap is allocated in per-tuple memory context. It's up to the caller to
 * copy it into a different context with the appropriate lifespan, if needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetAllUpdatedCols(
    relinfo: *mut ResultRelInfo,
    estate: *mut EState,
) -> *mut Bitmapset {
    let ret: *mut Bitmapset;
    let oldcxt: MemoryContext;

    oldcxt = MemoryContextSwitchTo(GetPerTupleMemoryContext(estate));

    ret = bms_union(
        ExecGetUpdatedCols(relinfo, estate),
        ExecGetExtraUpdatedCols(relinfo, estate),
    );

    MemoryContextSwitchTo(oldcxt);

    ret
}

/*
 * GetResultRTEPermissionInfo
 *		Looks up RTEPermissionInfo for ExecGet*Cols() routines
 */
unsafe fn GetResultRTEPermissionInfo(
    relinfo: *mut ResultRelInfo,
    estate: *mut EState,
) -> *mut RTEPermissionInfo {
    let rti: Index;
    let rte: *mut RangeTblEntry;
    let mut perminfo: *mut RTEPermissionInfo = null_mut();

    if !(*relinfo).ri_RootResultRelInfo.is_null() {
        /*
         * For inheritance child result relations (a partition routing target
         * of an INSERT or a child UPDATE target), this returns the root
         * parent's RTE to fetch the RTEPermissionInfo because that's the only
         * one that has one assigned.
         */
        rti = (*(*relinfo).ri_RootResultRelInfo).ri_RangeTableIndex;
    } else if (*relinfo).ri_RangeTableIndex != 0 {
        /*
         * Non-child result relation should have their own RTEPermissionInfo.
         */
        rti = (*relinfo).ri_RangeTableIndex;
    } else {
        /*
         * The relation isn't in the range table and it isn't a partition
         * routing target.  This ResultRelInfo must've been created only for
         * firing triggers and the relation is not being inserted into.  (See
         * ExecGetTriggerResultRel.)
         */
        rti = 0;
    }

    if rti > 0 {
        rte = exec_rt_fetch(rti, estate);
        perminfo = getRTEPermissionInfo((*estate).es_rteperminfos, rte);
    }

    perminfo
}

/*
 * ExecGetResultRelCheckAsUser
 *		Returns the user to modify passed-in result relation as
 *
 * The user is chosen by looking up the relation's or, if a child table, its
 * root parent's RTEPermissionInfo.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecGetResultRelCheckAsUser(
    relInfo: *mut ResultRelInfo,
    estate: *mut EState,
) -> Oid {
    pg_func!(ExecGetResultRelCheckAsUser);
    let perminfo: *mut RTEPermissionInfo = GetResultRTEPermissionInfo(relInfo, estate);

    /* XXX - maybe ok to return GetUserId() in this case? */
    if perminfo.is_null() {
        elog!(
            ERROR,
            "no RTEPermissionInfo found for result relation with OID %u",
            RelationGetRelid((*relInfo).ri_RelationDesc)
        );
    }

    if (*perminfo).checkAsUser != 0 {
        (*perminfo).checkAsUser
    } else {
        GetUserId()
    }
}
