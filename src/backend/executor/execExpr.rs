/*-------------------------------------------------------------------------
 *
 * execExpr.rs
 *	  Expression evaluation infrastructure.
 *
 *	During executor startup, we compile each expression tree (which has
 *	previously been processed by the parser and planner) into an ExprState,
 *	using ExecInitExpr() et al.  This converts the tree into a flat array
 *	of ExprEvalSteps, which may be thought of as instructions in a program.
 *	At runtime, we'll execute steps, starting with the first, until we reach
 *	an EEOP_DONE_{RETURN|NO_RETURN} opcode.
 *
 *	This file contains the "compilation" logic.  It is independent of the
 *	specific execution technology we use (switch statement, computed goto,
 *	JIT compilation, etc).
 *
 *	See src/backend/executor/README for some background, specifically the
 *	"Expression Trees and ExprState nodes", "Expression Initialization",
 *	and "Expression Evaluation" sections.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/execExpr.rs
 *
 * Ported from execExpr.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_short, c_ulong, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::{null, null_mut};

use pg_sys::libc::{memcpy, memset, strlen};
use pg_sys::*;

pg_check_decl!(ExecInitExpr(_, _));
pg_check_decl!(ExecInitExprWithParams(_, _));
pg_check_decl!(ExecInitQual(_, _));
pg_check_decl!(ExecInitCheck(_, _));
pg_check_decl!(ExecInitExprList(_, _));
pg_check_decl!(ExecBuildProjectionInfo(_, _, _, _, _));
pg_check_decl!(ExecBuildUpdateProjection(_, _, _, _, _, _, _));
pg_check_decl!(ExecPrepareExpr(_, _));
pg_check_decl!(ExecPrepareQual(_, _));
pg_check_decl!(ExecPrepareCheck(_, _));
pg_check_decl!(ExecPrepareExprList(_, _));
pg_check_decl!(ExecCheck(_, _));
pg_check_decl!(ExprEvalPushStep(_, _));
pg_check_decl!(ExecBuildAggTrans(_, _, _, _, _));
pg_check_decl!(ExecBuildHash32FromAttrs(_, _, _, _, _, _, _, _));
pg_check_decl!(ExecBuildHash32Expr(_, _, _, _, _, _, _, _));
pg_check_decl!(ExecBuildGroupingEqual(_, _, _, _, _, _, _, _, _));
pg_check_decl!(ExecBuildParamSetEqual(_, _, _, _, _, _, _));

#[repr(C)]
struct ExprSetupInfo {
    /*
     * Highest attribute numbers fetched from inner/outer/scan/old/new tuple
     * slots:
     */
    last_inner: AttrNumber,
    last_outer: AttrNumber,
    last_scan: AttrNumber,
    last_old: AttrNumber,
    last_new: AttrNumber,
    /* MULTIEXPR SubPlan nodes appearing in the expression: */
    multiexpr_subplans: *mut List,
}

/* Layout of the C struct, from sizeof/offsetof against the 19.0 headers. */
const _: () = {
    assert!(size_of::<ExprSetupInfo>() == 24);
    assert!(core::mem::align_of::<ExprSetupInfo>() == 8);
    assert!(offset_of!(ExprSetupInfo, last_inner) == 0);
    assert!(offset_of!(ExprSetupInfo, last_outer) == 2);
    assert!(offset_of!(ExprSetupInfo, last_scan) == 4);
    assert!(offset_of!(ExprSetupInfo, last_old) == 6);
    assert!(offset_of!(ExprSetupInfo, last_new) == 8);
    assert!(offset_of!(ExprSetupInfo, multiexpr_subplans) == 16);
};

/// `fcinfo->args[n]`, through a raw pointer to the flexible array member.
#[inline(always)]
unsafe fn fcinfo_arg(fcinfo: FunctionCallInfo, n: usize) -> *mut NullableDatum {
    (&raw mut (*fcinfo).args).cast::<NullableDatum>().add(n)
}

/*
 * ExecInitExpr: prepare an expression tree for execution
 *
 * This function builds and returns an ExprState implementing the given
 * Expr node tree.  The return ExprState can then be handed to ExecEvalExpr
 * for execution.  Because the Expr tree itself is read-only as far as
 * ExecInitExpr and ExecEvalExpr are concerned, several different executions
 * of the same plan tree can occur concurrently.  (But note that an ExprState
 * does mutate at runtime, so it can't be re-used concurrently.)
 *
 * This must be called in a memory context that will last as long as repeated
 * executions of the expression are needed.  Typically the context will be
 * the same as the per-query context of the associated ExprContext.
 *
 * Any Aggref, WindowFunc, or SubPlan nodes found in the tree are added to
 * the lists of such nodes held by the parent PlanState.
 *
 * Note: there is no ExecEndExpr function; we assume that any resource
 * cleanup needed will be handled by just releasing the memory context
 * in which the state tree is built.  Functions that require additional
 * cleanup work can register a shutdown callback in the ExprContext.
 *
 *	'node' is the root of the expression tree to compile.
 *	'parent' is the PlanState node that owns the expression.
 *
 * 'parent' may be NULL if we are preparing an expression that is not
 * associated with a plan tree.  (If so, it can't have aggs or subplans.)
 * Such cases should usually come through ExecPrepareExpr, not directly here.
 *
 * Also, if 'node' is NULL, we just return NULL.  This is convenient for some
 * callers that may or may not have an expression that needs to be compiled.
 * Note that a NULL ExprState pointer *cannot* be handed to ExecEvalExpr,
 * although ExecQual and ExecCheck will accept one (and treat it as "true").
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitExpr(node: *mut Expr, parent: *mut PlanState) -> *mut ExprState {
    let state: *mut ExprState;
    let mut scratch: ExprEvalStep = core::mem::zeroed();

    /* Special case: NULL expression produces a NULL ExprState pointer */
    if node.is_null() {
        return null_mut();
    }

    /* Initialize ExprState with empty step list */
    state = makeNode::<ExprState>(T_ExprState);
    (*state).expr = node;
    (*state).parent = parent;
    (*state).ext_params = null_mut();

    /* Insert setup steps as needed */
    ExecCreateExprSetupSteps(state, node as *mut Node);

    /* Compile the expression proper */
    ExecInitExprRec(
        node,
        state,
        &raw mut (*state).resvalue,
        &raw mut (*state).resnull,
    );

    /* Finally, append a DONE step */
    scratch.opcode = EEOP_DONE_RETURN as isize;
    ExprEvalPushStep(state, &raw const scratch);

    ExecReadyExpr(state);

    return state;
}

/*
 * ExecInitExprWithParams: prepare a standalone expression tree for execution
 *
 * This is the same as ExecInitExpr, except that there is no parent PlanState,
 * and instead we may have a ParamListInfo describing PARAM_EXTERN Params.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitExprWithParams(
    node: *mut Expr,
    ext_params: ParamListInfo,
) -> *mut ExprState {
    let state: *mut ExprState;
    let mut scratch: ExprEvalStep = core::mem::zeroed();

    /* Special case: NULL expression produces a NULL ExprState pointer */
    if node.is_null() {
        return null_mut();
    }

    /* Initialize ExprState with empty step list */
    state = makeNode::<ExprState>(T_ExprState);
    (*state).expr = node;
    (*state).parent = null_mut();
    (*state).ext_params = ext_params;

    /* Insert setup steps as needed */
    ExecCreateExprSetupSteps(state, node as *mut Node);

    /* Compile the expression proper */
    ExecInitExprRec(
        node,
        state,
        &raw mut (*state).resvalue,
        &raw mut (*state).resnull,
    );

    /* Finally, append a DONE step */
    scratch.opcode = EEOP_DONE_RETURN as isize;
    ExprEvalPushStep(state, &raw const scratch);

    ExecReadyExpr(state);

    return state;
}

/*
 * ExecInitQual: prepare a qual for execution by ExecQual
 *
 * Prepares for the evaluation of a conjunctive boolean expression (qual list
 * with implicit AND semantics) that returns true if none of the
 * subexpressions are false.
 *
 * We must return true if the list is empty.  Since that's a very common case,
 * we optimize it a bit further by translating to a NULL ExprState pointer
 * rather than setting up an ExprState that computes constant TRUE.  (Some
 * especially hot-spot callers of ExecQual detect this and avoid calling
 * ExecQual at all.)
 *
 * If any of the subexpressions yield NULL, then the result of the conjunction
 * is false.  This makes ExecQual primarily useful for evaluating WHERE
 * clauses, since SQL specifies that tuples with null WHERE results do not
 * get selected.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitQual(qual: *mut List, parent: *mut PlanState) -> *mut ExprState {
    let state: *mut ExprState;
    let mut scratch: ExprEvalStep = core::mem::zeroed();
    let mut adjust_jumps: *mut List = NIL;

    /* short-circuit (here and in ExecQual) for empty restriction list */
    if qual == NIL {
        return null_mut();
    }

    Assert!(IsA(qual, T_List));

    state = makeNode::<ExprState>(T_ExprState);
    (*state).expr = qual as *mut Expr;
    (*state).parent = parent;
    (*state).ext_params = null_mut();

    /* mark expression as to be used with ExecQual() */
    (*state).flags = EEO_FLAG_IS_QUAL as uint8;

    /* Insert setup steps as needed */
    ExecCreateExprSetupSteps(state, qual as *mut Node);

    /*
     * ExecQual() needs to return false for an expression returning NULL. That
     * allows us to short-circuit the evaluation the first time a NULL is
     * encountered.  As qual evaluation is a hot-path this warrants using a
     * special opcode for qual evaluation that's simpler than BOOL_AND (which
     * has more complex NULL handling).
     */
    scratch.opcode = EEOP_QUAL as isize;

    /*
     * We can use ExprState's resvalue/resnull as target for each qual expr.
     */
    scratch.resvalue = &raw mut (*state).resvalue;
    scratch.resnull = &raw mut (*state).resnull;

    foreach_ptr!(Expr, node, node__state, qual, {
        /* first evaluate expression */
        ExecInitExprRec(
            node,
            state,
            &raw mut (*state).resvalue,
            &raw mut (*state).resnull,
        );

        /* then emit EEOP_QUAL to detect if it's false (or null) */
        scratch.d.qualexpr.jumpdone = -1;
        ExprEvalPushStep(state, &raw const scratch);
        adjust_jumps = lappend_int(adjust_jumps, (*state).steps_len - 1);
    });

    /* adjust jump targets */
    foreach_int!(jump, jump__state, adjust_jumps, {
        let as_: *mut ExprEvalStep = (*state).steps.offset(jump as isize);

        Assert!((*as_).opcode == EEOP_QUAL as isize);
        Assert!((*as_).d.qualexpr.jumpdone == -1);
        (*as_).d.qualexpr.jumpdone = (*state).steps_len;
    });

    /*
     * At the end, we don't need to do anything more.  The last qual expr must
     * have yielded TRUE, and since its result is stored in the desired output
     * location, we're done.
     */
    scratch.opcode = EEOP_DONE_RETURN as isize;
    ExprEvalPushStep(state, &raw const scratch);

    ExecReadyExpr(state);

    return state;
}

/*
 * ExecInitCheck: prepare a check constraint for execution by ExecCheck
 *
 * This is much like ExecInitQual/ExecQual, except that a null result from
 * the conjunction is treated as TRUE.  This behavior is appropriate for
 * evaluating CHECK constraints, since SQL specifies that NULL constraint
 * conditions are not failures.
 *
 * Note that like ExecInitQual, this expects input in implicit-AND format.
 * Users of ExecCheck that have expressions in normal explicit-AND format
 * can just apply ExecInitExpr to produce suitable input for ExecCheck.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitCheck(qual: *mut List, parent: *mut PlanState) -> *mut ExprState {
    /* short-circuit (here and in ExecCheck) for empty restriction list */
    if qual == NIL {
        return null_mut();
    }

    Assert!(IsA(qual, T_List));

    /*
     * Just convert the implicit-AND list to an explicit AND (if there's more
     * than one entry), and compile normally.  Unlike ExecQual, we can't
     * short-circuit on NULL results, so the regular AND behavior is needed.
     */
    return ExecInitExpr(make_ands_explicit(qual), parent);
}

/*
 * Call ExecInitExpr() on a list of expressions, return a list of ExprStates.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitExprList(nodes: *mut List, parent: *mut PlanState) -> *mut List {
    let mut result: *mut List = NIL;
    let mut lc: *mut ListCell;

    foreach!(lc, nodes, {
        let e: *mut Expr = *lfirst(lc) as *mut Expr;

        result = lappend(result, ExecInitExpr(e, parent) as *mut c_void);
    });

    return result;
}

/*
 *		ExecBuildProjectionInfo
 *
 * Build a ProjectionInfo node for evaluating the given tlist in the given
 * econtext, and storing the result into the tuple slot.  (Caller must have
 * ensured that tuple slot has a descriptor matching the tlist!)
 *
 * inputDesc can be NULL, but if it is not, we check to see whether simple
 * Vars in the tlist match the descriptor.  It is important to provide
 * inputDesc for relation-scan plan nodes, as a cross check that the relation
 * hasn't been changed since the plan was made.  At higher levels of a plan,
 * there is no need to recheck.
 *
 * This is implemented by internally building an ExprState that performs the
 * whole projection in one go.
 *
 * Caution: before PG v10, the targetList was a list of ExprStates; now it
 * should be the planner-created targetlist, since we do the compilation here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBuildProjectionInfo(
    targetList: *mut List,
    econtext: *mut ExprContext,
    slot: *mut TupleTableSlot,
    parent: *mut PlanState,
    inputDesc: TupleDesc,
) -> *mut ProjectionInfo {
    let projInfo: *mut ProjectionInfo = makeNode::<ProjectionInfo>(T_ProjectionInfo);
    let state: *mut ExprState;
    let mut scratch: ExprEvalStep = core::mem::zeroed();
    let mut lc: *mut ListCell;

    (*projInfo).pi_exprContext = econtext;
    /* We embed ExprState into ProjectionInfo instead of doing extra palloc */
    (*projInfo).pi_state.type_ = T_ExprState;
    state = &raw mut (*projInfo).pi_state;
    (*state).expr = targetList as *mut Expr;
    (*state).parent = parent;
    (*state).ext_params = null_mut();

    (*state).resultslot = slot;

    /* Insert setup steps as needed */
    ExecCreateExprSetupSteps(state, targetList as *mut Node);

    /* Now compile each tlist column */
    foreach!(lc, targetList, {
        let tle: *mut TargetEntry = lfirst_node::<TargetEntry>(T_TargetEntry, lc);
        let mut variable: *mut Var = null_mut();
        let mut attnum: AttrNumber = 0;
        let mut isSafeVar: bool = false;

        /*
         * If tlist expression is a safe non-system Var, use the fast-path
         * ASSIGN_*_VAR opcodes.  "Safe" means that we don't need to apply
         * CheckVarSlotCompatibility() during plan startup.  If a source slot
         * was provided, we make the equivalent tests here; if a slot was not
         * provided, we assume that no check is needed because we're dealing
         * with a non-relation-scan-level expression.
         */
        if !(*tle).expr.is_null()
            && IsA((*tle).expr, T_Var)
            && (*((*tle).expr as *mut Var)).varattno > 0
        {
            /* Non-system Var, but how safe is it? */
            variable = (*tle).expr as *mut Var;
            attnum = (*variable).varattno;

            if inputDesc.is_null() {
                isSafeVar = true; /* can't check, just assume OK */
            } else if attnum as c_int <= (*inputDesc).natts {
                let attr: Form_pg_attribute = TupleDescAttr(inputDesc, attnum as c_int - 1);

                /*
                 * If user attribute is dropped or has a type mismatch, don't
                 * use ASSIGN_*_VAR.  Instead let the normal expression
                 * machinery handle it (which'll possibly error out).
                 */
                if !(*attr).attisdropped && (*variable).vartype == (*attr).atttypid {
                    isSafeVar = true;
                }
            }
        }

        if isSafeVar {
            /* Fast-path: just generate an EEOP_ASSIGN_*_VAR step */
            match (*variable).varno {
                INNER_VAR => {
                    /* get the tuple from the inner node */
                    scratch.opcode = EEOP_ASSIGN_INNER_VAR as isize;
                }

                OUTER_VAR => {
                    /* get the tuple from the outer node */
                    scratch.opcode = EEOP_ASSIGN_OUTER_VAR as isize;
                }

                /* INDEX_VAR is handled by default case */
                _ => {
                    /*
                     * Get the tuple from the relation being scanned, or the
                     * old/new tuple slot, if old/new values were requested.
                     */
                    match (*variable).varreturningtype {
                        VAR_RETURNING_DEFAULT => {
                            scratch.opcode = EEOP_ASSIGN_SCAN_VAR as isize;
                        }
                        VAR_RETURNING_OLD => {
                            scratch.opcode = EEOP_ASSIGN_OLD_VAR as isize;
                            (*state).flags |= EEO_FLAG_HAS_OLD as uint8;
                        }
                        VAR_RETURNING_NEW => {
                            scratch.opcode = EEOP_ASSIGN_NEW_VAR as isize;
                            (*state).flags |= EEO_FLAG_HAS_NEW as uint8;
                        }
                        /* the C switch has no default */
                        _ => {}
                    }
                }
            }

            scratch.d.assign_var.attnum = attnum as c_int - 1;
            scratch.d.assign_var.resultnum = (*tle).resno as c_int - 1;
            ExprEvalPushStep(state, &raw const scratch);
        } else {
            /*
             * Otherwise, compile the column expression normally.
             *
             * We can't tell the expression to evaluate directly into the
             * result slot, as the result slot (and the exprstate for that
             * matter) can change between executions.  We instead evaluate
             * into the ExprState's resvalue/resnull and then move.
             */
            ExecInitExprRec(
                (*tle).expr,
                state,
                &raw mut (*state).resvalue,
                &raw mut (*state).resnull,
            );

            /*
             * Column might be referenced multiple times in upper nodes, so
             * force value to R/O - but only if it could be an expanded datum.
             */
            if get_typlen(exprType((*tle).expr as *mut Node)) as c_int == -1 {
                scratch.opcode = EEOP_ASSIGN_TMP_MAKE_RO as isize;
            } else {
                scratch.opcode = EEOP_ASSIGN_TMP as isize;
            }
            scratch.d.assign_tmp.resultnum = (*tle).resno as c_int - 1;
            ExprEvalPushStep(state, &raw const scratch);
        }
    });

    scratch.opcode = EEOP_DONE_NO_RETURN as isize;
    ExprEvalPushStep(state, &raw const scratch);

    ExecReadyExpr(state);

    return projInfo;
}

/*
 *		ExecBuildUpdateProjection
 *
 * Build a ProjectionInfo node for constructing a new tuple during UPDATE.
 * The projection will be executed in the given econtext and the result will
 * be stored into the given tuple slot.  (Caller must have ensured that tuple
 * slot has a descriptor matching the target rel!)
 *
 * When evalTargetList is false, targetList contains the UPDATE ... SET
 * expressions that have already been computed by a subplan node; the values
 * from this tlist are assumed to be available in the "outer" tuple slot.
 * When evalTargetList is true, targetList contains the UPDATE ... SET
 * expressions that must be computed (which could contain references to
 * the outer, inner, or scan tuple slots).
 *
 * In either case, targetColnos contains a list of the target column numbers
 * corresponding to the non-resjunk entries of targetList.  The tlist values
 * are assigned into these columns of the result tuple slot.  Target columns
 * not listed in targetColnos are filled from the UPDATE's old tuple, which
 * is assumed to be available in the "scan" tuple slot.
 *
 * targetList can also contain resjunk columns.  These must be evaluated
 * if evalTargetList is true, but their values are discarded.
 *
 * relDesc must describe the relation we intend to update.
 *
 * This is basically a specialized variant of ExecBuildProjectionInfo.
 * However, it also performs sanity checks equivalent to ExecCheckPlanOutput.
 * Since we never make a normal tlist equivalent to the whole
 * tuple-to-be-assigned, there is no convenient way to apply
 * ExecCheckPlanOutput, so we must do our safety checks here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBuildUpdateProjection(
    targetList: *mut List,
    evalTargetList: bool,
    targetColnos: *mut List,
    relDesc: TupleDesc,
    econtext: *mut ExprContext,
    slot: *mut TupleTableSlot,
    parent: *mut PlanState,
) -> *mut ProjectionInfo {
    pg_func!(ExecBuildUpdateProjection);
    let projInfo: *mut ProjectionInfo = makeNode::<ProjectionInfo>(T_ProjectionInfo);
    let state: *mut ExprState;
    let mut nAssignableCols: c_int;
    let mut sawJunk: bool;
    let mut assignedCols: *mut Bitmapset;
    let mut deform: ExprSetupInfo = ExprSetupInfo {
        last_inner: 0,
        last_outer: 0,
        last_scan: 0,
        last_old: 0,
        last_new: 0,
        multiexpr_subplans: NIL,
    };
    let mut scratch: ExprEvalStep = core::mem::zeroed();
    let mut outerattnum: c_int;
    let mut lc: *mut ListCell;
    let mut lc2: *mut ListCell;

    (*projInfo).pi_exprContext = econtext;
    /* We embed ExprState into ProjectionInfo instead of doing extra palloc */
    (*projInfo).pi_state.type_ = T_ExprState;
    state = &raw mut (*projInfo).pi_state;
    if evalTargetList {
        (*state).expr = targetList as *mut Expr;
    } else {
        (*state).expr = null_mut(); /* not used */
    }
    (*state).parent = parent;
    (*state).ext_params = null_mut();

    (*state).resultslot = slot;

    /*
     * Examine the targetList to see how many non-junk columns there are, and
     * to verify that the non-junk columns come before the junk ones.
     */
    nAssignableCols = 0;
    sawJunk = false;
    foreach!(lc, targetList, {
        let tle: *mut TargetEntry = lfirst_node::<TargetEntry>(T_TargetEntry, lc);

        if (*tle).resjunk {
            sawJunk = true;
        } else {
            if sawJunk {
                elog!(ERROR, "subplan target list is out of order");
            }
            nAssignableCols += 1;
        }
    });

    /* We should have one targetColnos entry per non-junk column */
    if nAssignableCols != list_length(targetColnos) {
        elog!(ERROR, "targetColnos does not match subplan target list");
    }

    /*
     * Build a bitmapset of the columns in targetColnos.  (We could just use
     * list_member_int() tests, but that risks O(N^2) behavior with many
     * columns.)
     */
    assignedCols = null_mut();
    foreach!(lc, targetColnos, {
        let targetattnum: AttrNumber = *lfirst_int(lc) as AttrNumber;

        assignedCols = bms_add_member(assignedCols, targetattnum as c_int);
    });

    /*
     * We need to insert EEOP_*_FETCHSOME steps to ensure the input tuples are
     * sufficiently deconstructed.  The scan tuple must be deconstructed at
     * least as far as the last old column we need.
     */
    {
        let mut attnum: c_int = (*relDesc).natts;
        while attnum > 0 {
            let attr: *mut CompactAttribute = TupleDescCompactAttr(relDesc, attnum - 1);

            if CompactAttribute::attisdropped_raw(attr) {
                attnum -= 1;
                continue;
            }
            if bms_is_member(attnum, assignedCols) {
                attnum -= 1;
                continue;
            }
            deform.last_scan = attnum as AttrNumber;
            break;
        }
    }

    /*
     * If we're actually evaluating the tlist, incorporate its input
     * requirements too; otherwise, we'll just need to fetch the appropriate
     * number of columns of the "outer" tuple.
     */
    if evalTargetList {
        expr_setup_walker(targetList as *mut Node, &raw mut deform);
    } else {
        deform.last_outer = nAssignableCols as AttrNumber;
    }

    ExecPushExprSetupSteps(state, &raw mut deform);

    /*
     * Now generate code to evaluate the tlist's assignable expressions or
     * fetch them from the outer tuple, incidentally validating that they'll
     * be of the right data type.  The checks above ensure that the forboth()
     * will iterate over exactly the non-junk columns.  Note that we don't
     * bother evaluating any remaining resjunk columns.
     */
    outerattnum = 0;
    forboth!(lc, targetList, lc2, targetColnos, {
        let tle: *mut TargetEntry = lfirst_node::<TargetEntry>(T_TargetEntry, lc);
        let targetattnum: AttrNumber = *lfirst_int(lc2) as AttrNumber;
        let attr: Form_pg_attribute;

        Assert!(!(*tle).resjunk);

        /*
         * Apply sanity checks comparable to ExecCheckPlanOutput().
         */
        if targetattnum <= 0 || targetattnum as c_int > (*relDesc).natts {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("table row type and query-specified row type do not match"),
                errdetail!("Query has too many columns.")
            );
        }
        attr = TupleDescAttr(relDesc, targetattnum as c_int - 1);

        if (*attr).attisdropped {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("table row type and query-specified row type do not match"),
                errdetail!(
                    "Query provides a value for a dropped column at ordinal position %d.",
                    targetattnum as c_int
                )
            );
        }
        if exprType((*tle).expr as *mut Node) != (*attr).atttypid {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("table row type and query-specified row type do not match"),
                errdetail!(
                    "Table has type %s at ordinal position %d, but query expects %s.",
                    format_type_be((*attr).atttypid),
                    targetattnum as c_int,
                    format_type_be(exprType((*tle).expr as *mut Node))
                )
            );
        }

        /* OK, generate code to perform the assignment. */
        if evalTargetList {
            /*
             * We must evaluate the TLE's expression and assign it.  We do not
             * bother jumping through hoops for "safe" Vars like
             * ExecBuildProjectionInfo does; this is a relatively less-used
             * path and it doesn't seem worth expending code for that.
             */
            ExecInitExprRec(
                (*tle).expr,
                state,
                &raw mut (*state).resvalue,
                &raw mut (*state).resnull,
            );
            /* Needn't worry about read-only-ness here, either. */
            scratch.opcode = EEOP_ASSIGN_TMP as isize;
            scratch.d.assign_tmp.resultnum = targetattnum as c_int - 1;
            ExprEvalPushStep(state, &raw const scratch);
        } else {
            /* Just assign from the outer tuple. */
            scratch.opcode = EEOP_ASSIGN_OUTER_VAR as isize;
            scratch.d.assign_var.attnum = outerattnum;
            scratch.d.assign_var.resultnum = targetattnum as c_int - 1;
            ExprEvalPushStep(state, &raw const scratch);
        }
        outerattnum += 1;
    });

    /*
     * Now generate code to copy over any old columns that were not assigned
     * to, and to ensure that dropped columns are set to NULL.
     */
    {
        let mut attnum: c_int = 1;
        while attnum <= (*relDesc).natts {
            let attr: *mut CompactAttribute = TupleDescCompactAttr(relDesc, attnum - 1);

            if CompactAttribute::attisdropped_raw(attr) {
                /* Put a null into the ExprState's resvalue/resnull ... */
                scratch.opcode = EEOP_CONST as isize;
                scratch.resvalue = &raw mut (*state).resvalue;
                scratch.resnull = &raw mut (*state).resnull;
                scratch.d.constval.value = 0 as Datum;
                scratch.d.constval.isnull = true;
                ExprEvalPushStep(state, &raw const scratch);
                /* ... then assign it to the result slot */
                scratch.opcode = EEOP_ASSIGN_TMP as isize;
                scratch.d.assign_tmp.resultnum = attnum - 1;
                ExprEvalPushStep(state, &raw const scratch);
            } else if !bms_is_member(attnum, assignedCols) {
                /* Certainly the right type, so needn't check */
                scratch.opcode = EEOP_ASSIGN_SCAN_VAR as isize;
                scratch.d.assign_var.attnum = attnum - 1;
                scratch.d.assign_var.resultnum = attnum - 1;
                ExprEvalPushStep(state, &raw const scratch);
            }
            attnum += 1;
        }
    }

    scratch.opcode = EEOP_DONE_NO_RETURN as isize;
    ExprEvalPushStep(state, &raw const scratch);

    ExecReadyExpr(state);

    return projInfo;
}

/*
 * ExecPrepareExpr --- initialize for expression execution outside a normal
 * Plan tree context.
 *
 * This differs from ExecInitExpr in that we don't assume the caller is
 * already running in the EState's per-query context.  Also, we run the
 * passed expression tree through expression_planner() to prepare it for
 * execution.  (In ordinary Plan trees the regular planning process will have
 * made the appropriate transformations on expressions, but for standalone
 * expressions this won't have happened.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecPrepareExpr(
    mut node: *mut Expr,
    estate: *mut EState,
) -> *mut ExprState {
    let result: *mut ExprState;
    let oldcontext: MemoryContext;

    oldcontext = MemoryContextSwitchTo((*estate).es_query_cxt);

    node = expression_planner(node);

    result = ExecInitExpr(node, null_mut());

    MemoryContextSwitchTo(oldcontext);

    return result;
}

/*
 * ExecPrepareQual --- initialize for qual execution outside a normal
 * Plan tree context.
 *
 * This differs from ExecInitQual in that we don't assume the caller is
 * already running in the EState's per-query context.  Also, we run the
 * passed expression tree through expression_planner() to prepare it for
 * execution.  (In ordinary Plan trees the regular planning process will have
 * made the appropriate transformations on expressions, but for standalone
 * expressions this won't have happened.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecPrepareQual(
    mut qual: *mut List,
    estate: *mut EState,
) -> *mut ExprState {
    let result: *mut ExprState;
    let oldcontext: MemoryContext;

    oldcontext = MemoryContextSwitchTo((*estate).es_query_cxt);

    qual = expression_planner(qual as *mut Expr) as *mut List;

    result = ExecInitQual(qual, null_mut());

    MemoryContextSwitchTo(oldcontext);

    return result;
}

/*
 * ExecPrepareCheck -- initialize check constraint for execution outside a
 * normal Plan tree context.
 *
 * See ExecPrepareExpr() and ExecInitCheck() for details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecPrepareCheck(
    mut qual: *mut List,
    estate: *mut EState,
) -> *mut ExprState {
    let result: *mut ExprState;
    let oldcontext: MemoryContext;

    oldcontext = MemoryContextSwitchTo((*estate).es_query_cxt);

    qual = expression_planner(qual as *mut Expr) as *mut List;

    result = ExecInitCheck(qual, null_mut());

    MemoryContextSwitchTo(oldcontext);

    return result;
}

/*
 * Call ExecPrepareExpr() on each member of a list of Exprs, and return
 * a list of ExprStates.
 *
 * See ExecPrepareExpr() for details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecPrepareExprList(nodes: *mut List, estate: *mut EState) -> *mut List {
    let mut result: *mut List = NIL;
    let oldcontext: MemoryContext;
    let mut lc: *mut ListCell;

    /* Ensure that the list cell nodes are in the right context too */
    oldcontext = MemoryContextSwitchTo((*estate).es_query_cxt);

    foreach!(lc, nodes, {
        let e: *mut Expr = *lfirst(lc) as *mut Expr;

        result = lappend(result, ExecPrepareExpr(e, estate) as *mut c_void);
    });

    MemoryContextSwitchTo(oldcontext);

    return result;
}

/*
 * ExecCheck - evaluate a check constraint
 *
 * For check constraints, a null result is taken as TRUE, ie the constraint
 * passes.
 *
 * The check constraint may have been prepared with ExecInitCheck
 * (possibly via ExecPrepareCheck) if the caller had it in implicit-AND
 * format, but a regular boolean expression prepared with ExecInitExpr or
 * ExecPrepareExpr works too.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCheck(state: *mut ExprState, econtext: *mut ExprContext) -> bool {
    let ret: Datum;
    let mut isnull: bool = false; /* uninitialized in the C */

    /* short-circuit (here and in ExecInitCheck) for empty restriction list */
    if state.is_null() {
        return true;
    }

    /* verify that expression was not compiled using ExecInitQual */
    Assert!(((*state).flags as c_int & EEO_FLAG_IS_QUAL) == 0);

    ret = ExecEvalExprSwitchContext(state, econtext, &raw mut isnull);

    if isnull {
        return true;
    }

    return DatumGetBool(ret);
}

/*
 * Prepare a compiled expression for execution.  This has to be called for
 * every ExprState before it can be executed.
 *
 * NB: While this currently only calls ExecReadyInterpretedExpr(),
 * this will likely get extended to further expression evaluation methods.
 * Therefore this should be used instead of directly calling
 * ExecReadyInterpretedExpr().
 */
unsafe fn ExecReadyExpr(state: *mut ExprState) {
    if jit_compile_expr(state) {
        return;
    }

    ExecReadyInterpretedExpr(state);
}

/*
 * Append the steps necessary for the evaluation of node to ExprState->steps,
 * possibly recursing into sub-expressions of node.
 *
 * node - expression to evaluate
 * state - ExprState to whose ->steps to append the necessary operations
 * resv / resnull - where to store the result of the node into
 */
unsafe fn ExecInitExprRec(
    node: *mut Expr,
    state: *mut ExprState,
    resv: *mut Datum,
    resnull: *mut bool,
) {
    pg_func!(ExecInitExprRec);
    let mut scratch: ExprEvalStep = core::mem::zeroed();

    /* Guard against stack overflow due to overly complex expressions */
    check_stack_depth();

    /* Step's output location is always what the caller gave us */
    Assert!(!resv.is_null() && !resnull.is_null());
    scratch.resvalue = resv;
    scratch.resnull = resnull;

    /* cases should be ordered as they are in enum NodeTag */
    match nodeTag(node) {
        T_Var => {
            let variable: *mut Var = node as *mut Var;

            if (*variable).varattno as c_int == InvalidAttrNumber {
                /* whole-row Var */
                ExecInitWholeRowVar(&raw mut scratch, variable, state);
            } else if (*variable).varattno <= 0 {
                /* system column */
                scratch.d.var.attnum = (*variable).varattno as c_int;
                scratch.d.var.vartype = (*variable).vartype;
                scratch.d.var.varreturningtype = (*variable).varreturningtype;
                match (*variable).varno {
                    INNER_VAR => {
                        scratch.opcode = EEOP_INNER_SYSVAR as isize;
                    }
                    OUTER_VAR => {
                        scratch.opcode = EEOP_OUTER_SYSVAR as isize;
                    }

                    /* INDEX_VAR is handled by default case */
                    _ => {
                        match (*variable).varreturningtype {
                            VAR_RETURNING_DEFAULT => {
                                scratch.opcode = EEOP_SCAN_SYSVAR as isize;
                            }
                            VAR_RETURNING_OLD => {
                                scratch.opcode = EEOP_OLD_SYSVAR as isize;
                                (*state).flags |= EEO_FLAG_HAS_OLD as uint8;
                            }
                            VAR_RETURNING_NEW => {
                                scratch.opcode = EEOP_NEW_SYSVAR as isize;
                                (*state).flags |= EEO_FLAG_HAS_NEW as uint8;
                            }
                            /* the C switch has no default */
                            _ => {}
                        }
                    }
                }
            } else {
                /* regular user column */
                scratch.d.var.attnum = (*variable).varattno as c_int - 1;
                scratch.d.var.vartype = (*variable).vartype;
                scratch.d.var.varreturningtype = (*variable).varreturningtype;
                match (*variable).varno {
                    INNER_VAR => {
                        scratch.opcode = EEOP_INNER_VAR as isize;
                    }
                    OUTER_VAR => {
                        scratch.opcode = EEOP_OUTER_VAR as isize;
                    }

                    /* INDEX_VAR is handled by default case */
                    _ => {
                        match (*variable).varreturningtype {
                            VAR_RETURNING_DEFAULT => {
                                scratch.opcode = EEOP_SCAN_VAR as isize;
                            }
                            VAR_RETURNING_OLD => {
                                scratch.opcode = EEOP_OLD_VAR as isize;
                                (*state).flags |= EEO_FLAG_HAS_OLD as uint8;
                            }
                            VAR_RETURNING_NEW => {
                                scratch.opcode = EEOP_NEW_VAR as isize;
                                (*state).flags |= EEO_FLAG_HAS_NEW as uint8;
                            }
                            /* the C switch has no default */
                            _ => {}
                        }
                    }
                }
            }

            ExprEvalPushStep(state, &raw const scratch);
        }

        T_Const => {
            let con: *mut Const = node as *mut Const;

            scratch.opcode = EEOP_CONST as isize;
            scratch.d.constval.value = (*con).constvalue;
            scratch.d.constval.isnull = (*con).constisnull;

            ExprEvalPushStep(state, &raw const scratch);
        }

        T_Param => {
            let param: *mut Param = node as *mut Param;
            let params: ParamListInfo;

            match (*param).paramkind {
                PARAM_EXEC => {
                    scratch.opcode = EEOP_PARAM_EXEC as isize;
                    scratch.d.param.paramid = (*param).paramid;
                    scratch.d.param.paramtype = (*param).paramtype;
                    ExprEvalPushStep(state, &raw const scratch);
                }
                PARAM_EXTERN => {
                    /*
                     * If we have a relevant ParamCompileHook, use it;
                     * otherwise compile a standard EEOP_PARAM_EXTERN
                     * step.  ext_params, if supplied, takes precedence
                     * over info from the parent node's EState (if any).
                     */
                    if !(*state).ext_params.is_null() {
                        params = (*state).ext_params;
                    } else if !(*state).parent.is_null() && !(*(*state).parent).state.is_null() {
                        params = (*(*(*state).parent).state).es_param_list_info;
                    } else {
                        params = null_mut();
                    }
                    if !params.is_null() && (*params).paramCompile.is_some() {
                        (*params).paramCompile.unwrap_unchecked()(
                            params, param, state, resv, resnull,
                        );
                    } else {
                        scratch.opcode = EEOP_PARAM_EXTERN as isize;
                        scratch.d.param.paramid = (*param).paramid;
                        scratch.d.param.paramtype = (*param).paramtype;
                        ExprEvalPushStep(state, &raw const scratch);
                    }
                }
                _ => {
                    elog!(
                        ERROR,
                        "unrecognized paramkind: %d",
                        (*param).paramkind as c_int
                    );
                }
            }
        }

        T_Aggref => {
            let aggref: *mut Aggref = node as *mut Aggref;

            scratch.opcode = EEOP_AGGREF as isize;
            scratch.d.aggref.aggno = (*aggref).aggno;

            if !(*state).parent.is_null() && IsA((*state).parent, T_AggState) {
                let aggstate: *mut AggState = (*state).parent as *mut AggState;

                (*aggstate).aggs = lappend((*aggstate).aggs, aggref as *mut c_void);
            } else {
                /* planner messed up */
                elog!(ERROR, "Aggref found in non-Agg plan node");
            }

            ExprEvalPushStep(state, &raw const scratch);
        }

        T_GroupingFunc => {
            let grp_node: *mut GroupingFunc = node as *mut GroupingFunc;
            let agg: *mut Agg;

            if (*state).parent.is_null()
                || !IsA((*state).parent, T_AggState)
                || !IsA((*(*state).parent).plan, T_Agg)
            {
                elog!(ERROR, "GroupingFunc found in non-Agg plan node");
            }

            scratch.opcode = EEOP_GROUPING_FUNC as isize;

            agg = (*(*state).parent).plan as *mut Agg;

            if !(*agg).groupingSets.is_null() {
                scratch.d.grouping_func.clauses = (*grp_node).cols;
            } else {
                scratch.d.grouping_func.clauses = NIL;
            }

            ExprEvalPushStep(state, &raw const scratch);
        }

        T_WindowFunc => {
            let wfunc: *mut WindowFunc = node as *mut WindowFunc;
            let wfstate: *mut WindowFuncExprState =
                makeNode::<WindowFuncExprState>(T_WindowFuncExprState);

            (*wfstate).wfunc = wfunc;

            if !(*state).parent.is_null() && IsA((*state).parent, T_WindowAggState) {
                let winstate: *mut WindowAggState = (*state).parent as *mut WindowAggState;
                let nfuncs: c_int;

                (*winstate).funcs = lappend((*winstate).funcs, wfstate as *mut c_void);
                (*winstate).numfuncs = (*winstate).numfuncs.wrapping_add(1);
                nfuncs = (*winstate).numfuncs;
                if (*wfunc).winagg {
                    (*winstate).numaggs = (*winstate).numaggs.wrapping_add(1);
                }

                /* for now initialize agg using old style expressions */
                (*wfstate).args = ExecInitExprList((*wfunc).args, (*state).parent);
                (*wfstate).aggfilter = ExecInitExpr((*wfunc).aggfilter, (*state).parent);

                /*
                 * Complain if the windowfunc's arguments contain any
                 * windowfuncs; nested window functions are semantically
                 * nonsensical.  (This should have been caught earlier,
                 * but we defend against it here anyway.)
                 */
                if nfuncs != (*winstate).numfuncs {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_WINDOWING_ERROR),
                        errmsg!("window function calls cannot be nested")
                    );
                }
            } else {
                /* planner messed up */
                elog!(ERROR, "WindowFunc found in non-WindowAgg plan node");
            }

            scratch.opcode = EEOP_WINDOW_FUNC as isize;
            scratch.d.window_func.wfstate = wfstate;
            ExprEvalPushStep(state, &raw const scratch);
        }

        T_MergeSupportFunc => {
            /* must be in a MERGE, else something messed up */
            if (*state).parent.is_null()
                || !IsA((*state).parent, T_ModifyTableState)
                || (*((*state).parent as *mut ModifyTableState)).operation != CMD_MERGE
            {
                elog!(ERROR, "MergeSupportFunc found in non-merge plan node");
            }

            scratch.opcode = EEOP_MERGE_SUPPORT_FUNC as isize;
            ExprEvalPushStep(state, &raw const scratch);
        }

        T_SubscriptingRef => {
            let sbsref: *mut SubscriptingRef = node as *mut SubscriptingRef;

            ExecInitSubscriptingRef(&raw mut scratch, sbsref, state, resv, resnull);
        }

        T_FuncExpr => {
            let func: *mut FuncExpr = node as *mut FuncExpr;

            ExecInitFunc(
                &raw mut scratch,
                node,
                (*func).args,
                (*func).funcid,
                (*func).inputcollid,
                state,
            );
            ExprEvalPushStep(state, &raw const scratch);
        }

        T_OpExpr => {
            let op: *mut OpExpr = node as *mut OpExpr;

            ExecInitFunc(
                &raw mut scratch,
                node,
                (*op).args,
                (*op).opfuncid,
                (*op).inputcollid,
                state,
            );
            ExprEvalPushStep(state, &raw const scratch);
        }

        T_DistinctExpr => {
            let op: *mut DistinctExpr = node as *mut DistinctExpr;

            ExecInitFunc(
                &raw mut scratch,
                node,
                (*op).args,
                (*op).opfuncid,
                (*op).inputcollid,
                state,
            );

            /*
             * Change opcode of call instruction to EEOP_DISTINCT.
             *
             * XXX: historically we've not called the function usage
             * pgstat infrastructure - that seems inconsistent given that
             * we do so for normal function *and* operator evaluation.  If
             * we decided to do that here, we'd probably want separate
             * opcodes for FUSAGE or not.
             */
            scratch.opcode = EEOP_DISTINCT as isize;
            ExprEvalPushStep(state, &raw const scratch);
        }

        T_NullIfExpr => {
            let op: *mut NullIfExpr = node as *mut NullIfExpr;

            ExecInitFunc(
                &raw mut scratch,
                node,
                (*op).args,
                (*op).opfuncid,
                (*op).inputcollid,
                state,
            );

            /*
             * If first argument is of varlena type, we'll need to ensure
             * that the value passed to the comparison function is a
             * read-only pointer.
             */
            scratch.d.func.make_ro =
                get_typlen(exprType(*linitial((*op).args) as *mut Node)) as c_int == -1;

            /*
             * Change opcode of call instruction to EEOP_NULLIF.
             *
             * XXX: historically we've not called the function usage
             * pgstat infrastructure - that seems inconsistent given that
             * we do so for normal function *and* operator evaluation.  If
             * we decided to do that here, we'd probably want separate
             * opcodes for FUSAGE or not.
             */
            scratch.opcode = EEOP_NULLIF as isize;
            ExprEvalPushStep(state, &raw const scratch);
        }

        T_ScalarArrayOpExpr => {
            let opexpr: *mut ScalarArrayOpExpr = node as *mut ScalarArrayOpExpr;
            let scalararg: *mut Expr;
            let arrayarg: *mut Expr;
            let finfo: *mut FmgrInfo;
            let fcinfo: FunctionCallInfo;
            let mut aclresult: AclResult;
            let cmpfuncid: Oid;

            /*
             * Select the correct comparison function.  When we do hashed
             * NOT IN clauses, the opfuncid will be the inequality
             * comparison function and negfuncid will be set to equality.
             * We need to use the equality function for hash probes.
             */
            if OidIsValid((*opexpr).negfuncid) {
                Assert!(OidIsValid((*opexpr).hashfuncid));
                cmpfuncid = (*opexpr).negfuncid;
            } else {
                cmpfuncid = (*opexpr).opfuncid;
            }

            Assert!(list_length((*opexpr).args) == 2);
            scalararg = *linitial((*opexpr).args) as *mut Expr;
            arrayarg = *lsecond((*opexpr).args) as *mut Expr;

            /* Check permission to call function */
            aclresult = object_aclcheck(
                ProcedureRelationId as Oid,
                cmpfuncid,
                GetUserId(),
                ACL_EXECUTE as AclMode,
            );
            if aclresult != ACLCHECK_OK {
                aclcheck_error(aclresult, OBJECT_FUNCTION, get_func_name(cmpfuncid));
            }
            InvokeFunctionExecuteHook(cmpfuncid);

            if OidIsValid((*opexpr).hashfuncid) {
                aclresult = object_aclcheck(
                    ProcedureRelationId as Oid,
                    (*opexpr).hashfuncid,
                    GetUserId(),
                    ACL_EXECUTE as AclMode,
                );
                if aclresult != ACLCHECK_OK {
                    aclcheck_error(
                        aclresult,
                        OBJECT_FUNCTION,
                        get_func_name((*opexpr).hashfuncid),
                    );
                }
                InvokeFunctionExecuteHook((*opexpr).hashfuncid);
            }

            /* Set up the primary fmgr lookup information */
            finfo = palloc0_object::<FmgrInfo>();
            fcinfo = palloc0(SizeForFunctionCallInfo(2)) as FunctionCallInfo;
            fmgr_info(cmpfuncid, finfo);
            fmgr_info_set_expr(node as *mut Node, finfo);
            InitFunctionCallInfoData(
                fcinfo,
                finfo,
                2,
                (*opexpr).inputcollid,
                null_mut(),
                null_mut(),
            );

            /*
             * If hashfuncid is set, we create a EEOP_HASHED_SCALARARRAYOP
             * step instead of a EEOP_SCALARARRAYOP.  This provides much
             * faster lookup performance than the normal linear search
             * when the number of items in the array is anything but very
             * small.
             */
            if OidIsValid((*opexpr).hashfuncid) {
                /* Evaluate scalar directly into left function argument */
                ExecInitExprRec(
                    scalararg,
                    state,
                    &raw mut (*fcinfo_arg(fcinfo, 0)).value,
                    &raw mut (*fcinfo_arg(fcinfo, 0)).isnull,
                );

                /*
                 * Evaluate array argument into our return value.  There's
                 * no danger in that, because the return value is
                 * guaranteed to be overwritten by
                 * EEOP_HASHED_SCALARARRAYOP, and will not be passed to
                 * any other expression.
                 */
                ExecInitExprRec(arrayarg, state, resv, resnull);

                /* And perform the operation */
                scratch.opcode = EEOP_HASHED_SCALARARRAYOP as isize;
                scratch.d.hashedscalararrayop.inclause = (*opexpr).useOr;
                scratch.d.hashedscalararrayop.finfo = finfo;
                scratch.d.hashedscalararrayop.fcinfo_data = fcinfo;
                scratch.d.hashedscalararrayop.saop = opexpr;

                ExprEvalPushStep(state, &raw const scratch);
            } else {
                /* Evaluate scalar directly into left function argument */
                ExecInitExprRec(
                    scalararg,
                    state,
                    &raw mut (*fcinfo_arg(fcinfo, 0)).value,
                    &raw mut (*fcinfo_arg(fcinfo, 0)).isnull,
                );

                /*
                 * Evaluate array argument into our return value.  There's
                 * no danger in that, because the return value is
                 * guaranteed to be overwritten by EEOP_SCALARARRAYOP, and
                 * will not be passed to any other expression.
                 */
                ExecInitExprRec(arrayarg, state, resv, resnull);

                /* And perform the operation */
                scratch.opcode = EEOP_SCALARARRAYOP as isize;
                scratch.d.scalararrayop.element_type = InvalidOid;
                scratch.d.scalararrayop.useOr = (*opexpr).useOr;
                scratch.d.scalararrayop.finfo = finfo;
                scratch.d.scalararrayop.fcinfo_data = fcinfo;
                scratch.d.scalararrayop.fn_addr = (*finfo).fn_addr;
                ExprEvalPushStep(state, &raw const scratch);
            }
        }

        T_BoolExpr => {
            let boolexpr: *mut BoolExpr = node as *mut BoolExpr;
            let nargs: c_int = list_length((*boolexpr).args);
            let mut adjust_jumps: *mut List = NIL;
            let mut off: c_int;
            let mut lc: *mut ListCell;

            /* allocate scratch memory used by all steps of AND/OR */
            if (*boolexpr).boolop != NOT_EXPR {
                scratch.d.boolexpr.anynull = palloc_object::<bool>();
            }

            /*
             * For each argument evaluate the argument itself, then
             * perform the bool operation's appropriate handling.
             *
             * We can evaluate each argument into our result area, since
             * the short-circuiting logic means we only need to remember
             * previous NULL values.
             *
             * AND/OR is split into separate STEP_FIRST (one) / STEP (zero
             * or more) / STEP_LAST (one) steps, as each of those has to
             * perform different work.  The FIRST/LAST split is valid
             * because AND/OR have at least two arguments.
             */
            off = 0;
            foreach!(lc, (*boolexpr).args, {
                let arg: *mut Expr = *lfirst(lc) as *mut Expr;

                /* Evaluate argument into our output variable */
                ExecInitExprRec(arg, state, resv, resnull);

                /* Perform the appropriate step type */
                match (*boolexpr).boolop {
                    AND_EXPR => {
                        Assert!(nargs >= 2);

                        if off == 0 {
                            scratch.opcode = EEOP_BOOL_AND_STEP_FIRST as isize;
                        } else if off + 1 == nargs {
                            scratch.opcode = EEOP_BOOL_AND_STEP_LAST as isize;
                        } else {
                            scratch.opcode = EEOP_BOOL_AND_STEP as isize;
                        }
                    }
                    OR_EXPR => {
                        Assert!(nargs >= 2);

                        if off == 0 {
                            scratch.opcode = EEOP_BOOL_OR_STEP_FIRST as isize;
                        } else if off + 1 == nargs {
                            scratch.opcode = EEOP_BOOL_OR_STEP_LAST as isize;
                        } else {
                            scratch.opcode = EEOP_BOOL_OR_STEP as isize;
                        }
                    }
                    NOT_EXPR => {
                        Assert!(nargs == 1);

                        scratch.opcode = EEOP_BOOL_NOT_STEP as isize;
                    }
                    _ => {
                        elog!(
                            ERROR,
                            "unrecognized boolop: %d",
                            (*boolexpr).boolop as c_int
                        );
                    }
                }

                scratch.d.boolexpr.jumpdone = -1;
                ExprEvalPushStep(state, &raw const scratch);
                adjust_jumps = lappend_int(adjust_jumps, (*state).steps_len - 1);
                off += 1;
            });

            /* adjust jump targets */
            foreach!(lc, adjust_jumps, {
                let as_: *mut ExprEvalStep = (*state).steps.offset(*lfirst_int(lc) as isize);

                Assert!((*as_).d.boolexpr.jumpdone == -1);
                (*as_).d.boolexpr.jumpdone = (*state).steps_len;
            });
        }

        T_SubPlan => 'case: {
            let subplan: *mut SubPlan = node as *mut SubPlan;

            /*
             * Real execution of a MULTIEXPR SubPlan has already been
             * done. What we have to do here is return a dummy NULL record
             * value in case this targetlist element is assigned
             * someplace.
             */
            if (*subplan).subLinkType == MULTIEXPR_SUBLINK {
                scratch.opcode = EEOP_CONST as isize;
                scratch.d.constval.value = 0 as Datum;
                scratch.d.constval.isnull = true;
                ExprEvalPushStep(state, &raw const scratch);
                break 'case;
            }

            ExecInitSubPlanExpr(subplan, state, resv, resnull);
        }

        T_FieldSelect => {
            let fselect: *mut FieldSelect = node as *mut FieldSelect;

            /* evaluate row/record argument into result area */
            ExecInitExprRec((*fselect).arg, state, resv, resnull);

            /* and extract field */
            scratch.opcode = EEOP_FIELDSELECT as isize;
            scratch.d.fieldselect.fieldnum = (*fselect).fieldnum;
            scratch.d.fieldselect.resulttype = (*fselect).resulttype;
            scratch.d.fieldselect.rowcache.cacheptr = null_mut();

            ExprEvalPushStep(state, &raw const scratch);
        }

        T_FieldStore => {
            let fstore: *mut FieldStore = node as *mut FieldStore;
            let tupDesc: TupleDesc;
            let values: *mut Datum;
            let nulls: *mut bool;
            let ncolumns: c_int;
            let mut l1: *mut ListCell;
            let mut l2: *mut ListCell;

            /* Copy the tupdesc to describe result tuples */
            tupDesc = lookup_rowtype_tupdesc_copy((*fstore).resulttype, -1);
            ncolumns = (*tupDesc).natts;

            /* create workspace for column values */
            values = palloc_array::<Datum>(ncolumns as Size);
            nulls = palloc_array::<bool>(ncolumns as Size);

            /* emit code to evaluate the composite input value */
            ExecInitExprRec((*fstore).arg, state, resv, resnull);

            /* next, deform the input tuple into our workspace */
            scratch.opcode = EEOP_FIELDSTORE_DEFORM as isize;
            scratch.d.fieldstore.fstore = fstore;
            scratch.d.fieldstore.tupdesc = tupDesc;
            scratch.d.fieldstore.values = values;
            scratch.d.fieldstore.nulls = nulls;
            ExprEvalPushStep(state, &raw const scratch);

            /* evaluate new field values, store in workspace columns */
            forboth!(l1, (*fstore).newvals, l2, (*fstore).fieldnums, {
                let e: *mut Expr = *lfirst(l1) as *mut Expr;
                let etype: Oid = exprType(e as *mut Node);
                let fieldnum: AttrNumber = *lfirst_int(l2) as AttrNumber;
                let atttype: Oid = (*TupleDescAttr(tupDesc, fieldnum as c_int - 1)).atttypid;
                let save_innermost_caseval: *mut Datum;
                let save_innermost_casenull: *mut bool;

                if fieldnum <= 0 || fieldnum as c_int > ncolumns {
                    elog!(
                        ERROR,
                        "field number %d is out of range in FieldStore",
                        fieldnum as c_int
                    );
                }

                /*
                 * Be paranoid about the plan and the current type
                 * definition having gotten out of sync.
                 */
                if etype != atttype {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATATYPE_MISMATCH),
                        errmsg!(
                            "attribute %d of type %s has wrong type",
                            fieldnum as c_int,
                            format_type_be((*fstore).resulttype)
                        ),
                        errdetail!(
                            "Attribute has type %s, but query expects %s.",
                            format_type_be(atttype),
                            format_type_be(etype)
                        )
                    );
                }

                /*
                 * Use the CaseTestExpr mechanism to pass down the old
                 * value of the field being replaced; this is needed in
                 * case the newval is itself a FieldStore or
                 * SubscriptingRef that has to obtain and modify the old
                 * value.  It's safe to reuse the CASE mechanism because
                 * there cannot be a CASE between here and where the value
                 * would be needed, and a field assignment can't be within
                 * a CASE either.  (So saving and restoring
                 * innermost_caseval is just paranoia, but let's do it
                 * anyway.)
                 *
                 * Another non-obvious point is that it's safe to use the
                 * field's values[]/nulls[] entries as both the caseval
                 * source and the result address for this subexpression.
                 * That's okay only because (1) both FieldStore and
                 * SubscriptingRef evaluate their arg or refexpr inputs
                 * first, and (2) any such CaseTestExpr is directly the
                 * arg or refexpr input.  So any read of the caseval will
                 * occur before there's a chance to overwrite it.  Also,
                 * if multiple entries in the newvals/fieldnums lists
                 * target the same field, they'll effectively be applied
                 * left-to-right which is what we want.
                 */
                save_innermost_caseval = (*state).innermost_caseval;
                save_innermost_casenull = (*state).innermost_casenull;
                (*state).innermost_caseval = values.offset((fieldnum as c_int - 1) as isize);
                (*state).innermost_casenull = nulls.offset((fieldnum as c_int - 1) as isize);

                ExecInitExprRec(
                    e,
                    state,
                    values.offset((fieldnum as c_int - 1) as isize),
                    nulls.offset((fieldnum as c_int - 1) as isize),
                );

                (*state).innermost_caseval = save_innermost_caseval;
                (*state).innermost_casenull = save_innermost_casenull;
            });

            /* finally, form result tuple */
            scratch.opcode = EEOP_FIELDSTORE_FORM as isize;
            scratch.d.fieldstore.fstore = fstore;
            scratch.d.fieldstore.tupdesc = tupDesc;
            scratch.d.fieldstore.values = values;
            scratch.d.fieldstore.nulls = nulls;
            ExprEvalPushStep(state, &raw const scratch);
        }

        T_RelabelType => {
            /* relabel doesn't need to do anything at runtime */
            let relabel: *mut RelabelType = node as *mut RelabelType;

            ExecInitExprRec((*relabel).arg, state, resv, resnull);
        }

        T_CoerceViaIO => {
            let iocoerce: *mut CoerceViaIO = node as *mut CoerceViaIO;
            let mut iofunc: Oid = InvalidOid; /* uninitialized in the C */
            let mut typisvarlena: bool = false; /* uninitialized in the C */
            let mut typioparam: Oid = InvalidOid; /* uninitialized in the C */
            let fcinfo_in: FunctionCallInfo;

            /* evaluate argument into step's result area */
            ExecInitExprRec((*iocoerce).arg, state, resv, resnull);

            /*
             * Prepare both output and input function calls, to be
             * evaluated inside a single evaluation step for speed - this
             * can be a very common operation.
             *
             * We don't check permissions here as a type's input/output
             * function are assumed to be executable by everyone.
             */
            if (*state).escontext.is_null() {
                scratch.opcode = EEOP_IOCOERCE as isize;
            } else {
                scratch.opcode = EEOP_IOCOERCE_SAFE as isize;
            }

            /* lookup the source type's output function */
            scratch.d.iocoerce.finfo_out = palloc0_object::<FmgrInfo>();
            scratch.d.iocoerce.fcinfo_data_out =
                palloc0(SizeForFunctionCallInfo(1)) as FunctionCallInfo;

            getTypeOutputInfo(
                exprType((*iocoerce).arg as *mut Node),
                &raw mut iofunc,
                &raw mut typisvarlena,
            );
            fmgr_info(iofunc, scratch.d.iocoerce.finfo_out);
            fmgr_info_set_expr(node as *mut Node, scratch.d.iocoerce.finfo_out);
            InitFunctionCallInfoData(
                scratch.d.iocoerce.fcinfo_data_out,
                scratch.d.iocoerce.finfo_out,
                1,
                InvalidOid,
                null_mut(),
                null_mut(),
            );

            /* lookup the result type's input function */
            scratch.d.iocoerce.finfo_in = palloc0_object::<FmgrInfo>();
            scratch.d.iocoerce.fcinfo_data_in =
                palloc0(SizeForFunctionCallInfo(3)) as FunctionCallInfo;

            getTypeInputInfo((*iocoerce).resulttype, &raw mut iofunc, &raw mut typioparam);
            fmgr_info(iofunc, scratch.d.iocoerce.finfo_in);
            fmgr_info_set_expr(node as *mut Node, scratch.d.iocoerce.finfo_in);
            InitFunctionCallInfoData(
                scratch.d.iocoerce.fcinfo_data_in,
                scratch.d.iocoerce.finfo_in,
                3,
                InvalidOid,
                null_mut(),
                null_mut(),
            );

            /*
             * We can preload the second and third arguments for the input
             * function, since they're constants.
             */
            fcinfo_in = scratch.d.iocoerce.fcinfo_data_in;
            (*fcinfo_arg(fcinfo_in, 1)).value = ObjectIdGetDatum(typioparam);
            (*fcinfo_arg(fcinfo_in, 1)).isnull = false;
            (*fcinfo_arg(fcinfo_in, 2)).value = Int32GetDatum(-1);
            (*fcinfo_arg(fcinfo_in, 2)).isnull = false;

            (*fcinfo_in).context = (*state).escontext as *mut Node;

            ExprEvalPushStep(state, &raw const scratch);
        }

        T_ArrayCoerceExpr => {
            let acoerce: *mut ArrayCoerceExpr = node as *mut ArrayCoerceExpr;
            let resultelemtype: Oid;
            let mut elemstate: *mut ExprState;

            /* evaluate argument into step's result area */
            ExecInitExprRec((*acoerce).arg, state, resv, resnull);

            resultelemtype = get_element_type((*acoerce).resulttype);
            if !OidIsValid(resultelemtype) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("target type is not an array")
                );
            }

            /*
             * Construct a sub-expression for the per-element expression;
             * but don't ready it until after we check it for triviality.
             * We assume it hasn't any Var references, but does have a
             * CaseTestExpr representing the source array element values.
             */
            elemstate = makeNode::<ExprState>(T_ExprState);
            (*elemstate).expr = (*acoerce).elemexpr;
            (*elemstate).parent = (*state).parent;
            (*elemstate).ext_params = (*state).ext_params;

            (*elemstate).innermost_caseval = palloc_object::<Datum>();
            (*elemstate).innermost_casenull = palloc_object::<bool>();

            ExecInitExprRec(
                (*acoerce).elemexpr,
                elemstate,
                &raw mut (*elemstate).resvalue,
                &raw mut (*elemstate).resnull,
            );

            if (*elemstate).steps_len == 1
                && (*(*elemstate).steps.offset(0)).opcode == EEOP_CASE_TESTVAL as isize
            {
                /* Trivial, so we need no per-element work at runtime */
                elemstate = null_mut();
            } else {
                /* Not trivial, so append a DONE step */
                scratch.opcode = EEOP_DONE_RETURN as isize;
                ExprEvalPushStep(elemstate, &raw const scratch);
                /* and ready the subexpression */
                ExecReadyExpr(elemstate);
            }

            scratch.opcode = EEOP_ARRAYCOERCE as isize;
            scratch.d.arraycoerce.elemexprstate = elemstate;
            scratch.d.arraycoerce.resultelemtype = resultelemtype;

            if !elemstate.is_null() {
                /* Set up workspace for array_map */
                scratch.d.arraycoerce.amstate = palloc0_object::<ArrayMapState>();
            } else {
                /* Don't need workspace if there's no subexpression */
                scratch.d.arraycoerce.amstate = null_mut();
            }

            ExprEvalPushStep(state, &raw const scratch);
        }

        T_ConvertRowtypeExpr => {
            let convert: *mut ConvertRowtypeExpr = node as *mut ConvertRowtypeExpr;
            let rowcachep: *mut ExprEvalRowtypeCache;

            /* cache structs must be out-of-line for space reasons */
            rowcachep = palloc(2 * size_of::<ExprEvalRowtypeCache>()) as *mut ExprEvalRowtypeCache;
            (*rowcachep.offset(0)).cacheptr = null_mut();
            (*rowcachep.offset(1)).cacheptr = null_mut();

            /* evaluate argument into step's result area */
            ExecInitExprRec((*convert).arg, state, resv, resnull);

            /* and push conversion step */
            scratch.opcode = EEOP_CONVERT_ROWTYPE as isize;
            scratch.d.convert_rowtype.inputtype = exprType((*convert).arg as *mut Node);
            scratch.d.convert_rowtype.outputtype = (*convert).resulttype;
            scratch.d.convert_rowtype.incache = rowcachep.offset(0);
            scratch.d.convert_rowtype.outcache = rowcachep.offset(1);
            scratch.d.convert_rowtype.map = null_mut();

            ExprEvalPushStep(state, &raw const scratch);
        }

        /* note that CaseWhen expressions are handled within this block */
        T_CaseExpr => {
            let caseExpr: *mut CaseExpr = node as *mut CaseExpr;
            let mut adjust_jumps: *mut List = NIL;
            let mut caseval: *mut Datum = null_mut();
            let mut casenull: *mut bool = null_mut();
            let mut lc: *mut ListCell;

            /*
             * If there's a test expression, we have to evaluate it and
             * save the value where the CaseTestExpr placeholders can find
             * it.
             */
            if !(*caseExpr).arg.is_null() {
                /* Evaluate testexpr into caseval/casenull workspace */
                caseval = palloc_object::<Datum>();
                casenull = palloc_object::<bool>();

                ExecInitExprRec((*caseExpr).arg, state, caseval, casenull);

                /*
                 * Since value might be read multiple times, force to R/O
                 * - but only if it could be an expanded datum.
                 */
                if get_typlen(exprType((*caseExpr).arg as *mut Node)) as c_int == -1 {
                    /* change caseval in-place */
                    scratch.opcode = EEOP_MAKE_READONLY as isize;
                    scratch.resvalue = caseval;
                    scratch.resnull = casenull;
                    scratch.d.make_readonly.value = caseval;
                    scratch.d.make_readonly.isnull = casenull;
                    ExprEvalPushStep(state, &raw const scratch);
                    /* restore normal settings of scratch fields */
                    scratch.resvalue = resv;
                    scratch.resnull = resnull;
                }
            }

            /*
             * Prepare to evaluate each of the WHEN clauses in turn; as
             * soon as one is true we return the value of the
             * corresponding THEN clause.  If none are true then we return
             * the value of the ELSE clause, or NULL if there is none.
             */
            foreach!(lc, (*caseExpr).args, {
                let when: *mut CaseWhen = *lfirst(lc) as *mut CaseWhen;
                let save_innermost_caseval: *mut Datum;
                let save_innermost_casenull: *mut bool;
                let whenstep: c_int;

                /*
                 * Make testexpr result available to CaseTestExpr nodes
                 * within the condition.  We must save and restore prior
                 * setting of innermost_caseval fields, in case this node
                 * is itself within a larger CASE.
                 *
                 * If there's no test expression, we don't actually need
                 * to save and restore these fields; but it's less code to
                 * just do so unconditionally.
                 */
                save_innermost_caseval = (*state).innermost_caseval;
                save_innermost_casenull = (*state).innermost_casenull;
                (*state).innermost_caseval = caseval;
                (*state).innermost_casenull = casenull;

                /* evaluate condition into CASE's result variables */
                ExecInitExprRec((*when).expr, state, resv, resnull);

                (*state).innermost_caseval = save_innermost_caseval;
                (*state).innermost_casenull = save_innermost_casenull;

                /* If WHEN result isn't true, jump to next CASE arm */
                scratch.opcode = EEOP_JUMP_IF_NOT_TRUE as isize;
                scratch.d.jump.jumpdone = -1; /* computed later */
                ExprEvalPushStep(state, &raw const scratch);
                whenstep = (*state).steps_len - 1;

                /*
                 * If WHEN result is true, evaluate THEN result, storing
                 * it into the CASE's result variables.
                 */
                ExecInitExprRec((*when).result, state, resv, resnull);

                /* Emit JUMP step to jump to end of CASE's code */
                scratch.opcode = EEOP_JUMP as isize;
                scratch.d.jump.jumpdone = -1; /* computed later */
                ExprEvalPushStep(state, &raw const scratch);

                /*
                 * Don't know address for that jump yet, compute once the
                 * whole CASE expression is built.
                 */
                adjust_jumps = lappend_int(adjust_jumps, (*state).steps_len - 1);

                /*
                 * But we can set WHEN test's jump target now, to make it
                 * jump to the next WHEN subexpression or the ELSE.
                 */
                (*(*state).steps.offset(whenstep as isize)).d.jump.jumpdone = (*state).steps_len;
            });

            /* transformCaseExpr always adds a default */
            Assert!(!(*caseExpr).defresult.is_null());

            /* evaluate ELSE expr into CASE's result variables */
            ExecInitExprRec((*caseExpr).defresult, state, resv, resnull);

            /* adjust jump targets */
            foreach!(lc, adjust_jumps, {
                let as_: *mut ExprEvalStep = (*state).steps.offset(*lfirst_int(lc) as isize);

                Assert!((*as_).opcode == EEOP_JUMP as isize);
                Assert!((*as_).d.jump.jumpdone == -1);
                (*as_).d.jump.jumpdone = (*state).steps_len;
            });
        }

        T_CaseTestExpr => {
            /*
             * Read from location identified by innermost_caseval.  Note
             * that innermost_caseval could be NULL, if this node isn't
             * actually within a CaseExpr, ArrayCoerceExpr, etc structure.
             * That can happen because some parts of the system abuse
             * CaseTestExpr to cause a read of a value externally supplied
             * in econtext->caseValue_datum.  We'll take care of that by
             * generating a specialized operation.
             */
            if (*state).innermost_caseval.is_null() {
                scratch.opcode = EEOP_CASE_TESTVAL_EXT as isize;
            } else {
                scratch.opcode = EEOP_CASE_TESTVAL as isize;
                scratch.d.casetest.value = (*state).innermost_caseval;
                scratch.d.casetest.isnull = (*state).innermost_casenull;
            }
            ExprEvalPushStep(state, &raw const scratch);
        }

        T_ArrayExpr => {
            let arrayexpr: *mut ArrayExpr = node as *mut ArrayExpr;
            let nelems: c_int = list_length((*arrayexpr).elements);
            let mut lc: *mut ListCell;
            let mut elemoff: c_int;

            /*
             * Evaluate by computing each element, and then forming the
             * array.  Elements are computed into scratch arrays
             * associated with the ARRAYEXPR step.
             */
            scratch.opcode = EEOP_ARRAYEXPR as isize;
            scratch.d.arrayexpr.elemvalues = palloc_array::<Datum>(nelems as Size);
            scratch.d.arrayexpr.elemnulls = palloc_array::<bool>(nelems as Size);
            scratch.d.arrayexpr.nelems = nelems;

            /* fill remaining fields of step */
            scratch.d.arrayexpr.multidims = (*arrayexpr).multidims;
            scratch.d.arrayexpr.elemtype = (*arrayexpr).element_typeid;

            /* do one-time catalog lookup for type info */
            get_typlenbyvalalign(
                (*arrayexpr).element_typeid,
                &raw mut scratch.d.arrayexpr.elemlength,
                &raw mut scratch.d.arrayexpr.elembyval,
                &raw mut scratch.d.arrayexpr.elemalign,
            );

            /* prepare to evaluate all arguments */
            elemoff = 0;
            foreach!(lc, (*arrayexpr).elements, {
                let e: *mut Expr = *lfirst(lc) as *mut Expr;

                ExecInitExprRec(
                    e,
                    state,
                    scratch.d.arrayexpr.elemvalues.offset(elemoff as isize),
                    scratch.d.arrayexpr.elemnulls.offset(elemoff as isize),
                );
                elemoff += 1;
            });

            /* and then collect all into an array */
            ExprEvalPushStep(state, &raw const scratch);
        }

        T_RowExpr => {
            let rowexpr: *mut RowExpr = node as *mut RowExpr;
            let mut nelems: c_int = list_length((*rowexpr).args);
            let tupdesc: TupleDesc;
            let mut i: c_int;
            let mut l: *mut ListCell;

            /* Build tupdesc to describe result tuples */
            if (*rowexpr).row_typeid == RECORDOID as Oid {
                /* generic record, use types of given expressions */
                tupdesc = ExecTypeFromExprList((*rowexpr).args);
                /* ... but adopt RowExpr's column aliases */
                ExecTypeSetColNames(tupdesc, (*rowexpr).colnames);
                /* Bless the tupdesc so it can be looked up later */
                BlessTupleDesc(tupdesc);
            } else {
                /* it's been cast to a named type, use that */
                tupdesc = lookup_rowtype_tupdesc_copy((*rowexpr).row_typeid, -1);
            }

            /*
             * In the named-type case, the tupdesc could have more columns
             * than are in the args list, since the type might have had
             * columns added since the ROW() was parsed.  We want those
             * extra columns to go to nulls, so we make sure that the
             * workspace arrays are large enough and then initialize any
             * extra columns to read as NULLs.
             */
            Assert!(nelems <= (*tupdesc).natts);
            nelems = Max(nelems, (*tupdesc).natts);

            /*
             * Evaluate by first building datums for each field, and then
             * a final step forming the composite datum.
             */
            scratch.opcode = EEOP_ROW as isize;
            scratch.d.row.tupdesc = tupdesc;

            /* space for the individual field datums */
            scratch.d.row.elemvalues = palloc_array::<Datum>(nelems as Size);
            scratch.d.row.elemnulls = palloc_array::<bool>(nelems as Size);
            /* as explained above, make sure any extra columns are null */
            memset(
                scratch.d.row.elemnulls as *mut c_void,
                true as c_int,
                size_of::<bool>().wrapping_mul(nelems as usize),
            );

            /* Set up evaluation, skipping any deleted columns */
            i = 0;
            foreach!(l, (*rowexpr).args, {
                let att: Form_pg_attribute = TupleDescAttr(tupdesc, i);
                let mut e: *mut Expr = *lfirst(l) as *mut Expr;

                if !(*att).attisdropped {
                    /*
                     * Guard against ALTER COLUMN TYPE on rowtype since
                     * the RowExpr was created.  XXX should we check
                     * typmod too?	Not sure we can be sure it'll be the
                     * same.
                     */
                    if exprType(e as *mut Node) != (*att).atttypid {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATATYPE_MISMATCH),
                            errmsg!(
                                "ROW() column has type %s instead of type %s",
                                format_type_be(exprType(e as *mut Node)),
                                format_type_be((*att).atttypid)
                            )
                        );
                    }
                } else {
                    /*
                     * Ignore original expression and insert a NULL. We
                     * don't really care what type of NULL it is, so
                     * always make an int4 NULL.
                     */
                    e = makeNullConst(INT4OID as Oid, -1, InvalidOid) as *mut Expr;
                }

                /* Evaluate column expr into appropriate workspace slot */
                ExecInitExprRec(
                    e,
                    state,
                    scratch.d.row.elemvalues.offset(i as isize),
                    scratch.d.row.elemnulls.offset(i as isize),
                );
                i += 1;
            });

            /* And finally build the row value */
            ExprEvalPushStep(state, &raw const scratch);
        }

        T_RowCompareExpr => {
            let rcexpr: *mut RowCompareExpr = node as *mut RowCompareExpr;
            let nopers: c_int = list_length((*rcexpr).opnos);
            let mut adjust_jumps: *mut List = NIL;
            let mut l_left_expr: *mut ListCell;
            let mut l_right_expr: *mut ListCell;
            let mut l_opno: *mut ListCell;
            let mut l_opfamily: *mut ListCell;
            let mut l_inputcollid: *mut ListCell;
            let mut lc: *mut ListCell;

            /*
             * Iterate over each field, prepare comparisons.  To handle
             * NULL results, prepare jumps to after the expression.  If a
             * comparison yields a != 0 result, jump to the final step.
             */
            Assert!(list_length((*rcexpr).largs) == nopers);
            Assert!(list_length((*rcexpr).rargs) == nopers);
            Assert!(list_length((*rcexpr).opfamilies) == nopers);
            Assert!(list_length((*rcexpr).inputcollids) == nopers);

            forfive!(
                l_left_expr,
                (*rcexpr).largs,
                l_right_expr,
                (*rcexpr).rargs,
                l_opno,
                (*rcexpr).opnos,
                l_opfamily,
                (*rcexpr).opfamilies,
                l_inputcollid,
                (*rcexpr).inputcollids,
                {
                    let left_expr: *mut Expr = *lfirst(l_left_expr) as *mut Expr;
                    let right_expr: *mut Expr = *lfirst(l_right_expr) as *mut Expr;
                    let opno: Oid = lfirst_oid(l_opno);
                    let opfamily: Oid = lfirst_oid(l_opfamily);
                    let inputcollid: Oid = lfirst_oid(l_inputcollid);
                    let mut strategy: c_int = 0; /* uninitialized in the C */
                    let mut lefttype: Oid = InvalidOid; /* uninitialized in the C */
                    let mut righttype: Oid = InvalidOid; /* uninitialized in the C */
                    let proc_: Oid;
                    let finfo: *mut FmgrInfo;
                    let fcinfo: FunctionCallInfo;

                    get_op_opfamily_properties(
                        opno,
                        opfamily,
                        false,
                        &raw mut strategy,
                        &raw mut lefttype,
                        &raw mut righttype,
                    );
                    proc_ = get_opfamily_proc(opfamily, lefttype, righttype, BTORDER_PROC as int16);
                    if !OidIsValid(proc_) {
                        elog!(
                            ERROR,
                            "missing support function %d(%u,%u) in opfamily %u",
                            BTORDER_PROC as c_int,
                            lefttype,
                            righttype,
                            opfamily
                        );
                    }

                    /* Set up the primary fmgr lookup information */
                    finfo = palloc0_object::<FmgrInfo>();
                    fcinfo = palloc0(SizeForFunctionCallInfo(2)) as FunctionCallInfo;
                    fmgr_info(proc_, finfo);
                    fmgr_info_set_expr(node as *mut Node, finfo);
                    InitFunctionCallInfoData(fcinfo, finfo, 2, inputcollid, null_mut(), null_mut());

                    /*
                     * If we enforced permissions checks on index support
                     * functions, we'd need to make a check here.  But the
                     * index support machinery doesn't do that, and thus
                     * neither does this code.
                     */

                    /* evaluate left and right args directly into fcinfo */
                    ExecInitExprRec(
                        left_expr,
                        state,
                        &raw mut (*fcinfo_arg(fcinfo, 0)).value,
                        &raw mut (*fcinfo_arg(fcinfo, 0)).isnull,
                    );
                    ExecInitExprRec(
                        right_expr,
                        state,
                        &raw mut (*fcinfo_arg(fcinfo, 1)).value,
                        &raw mut (*fcinfo_arg(fcinfo, 1)).isnull,
                    );

                    scratch.opcode = EEOP_ROWCOMPARE_STEP as isize;
                    scratch.d.rowcompare_step.finfo = finfo;
                    scratch.d.rowcompare_step.fcinfo_data = fcinfo;
                    scratch.d.rowcompare_step.fn_addr = (*finfo).fn_addr;
                    /* jump targets filled below */
                    scratch.d.rowcompare_step.jumpnull = -1;
                    scratch.d.rowcompare_step.jumpdone = -1;

                    ExprEvalPushStep(state, &raw const scratch);
                    adjust_jumps = lappend_int(adjust_jumps, (*state).steps_len - 1);
                }
            );

            /*
             * We could have a zero-column rowtype, in which case the rows
             * necessarily compare equal.
             */
            if nopers == 0 {
                scratch.opcode = EEOP_CONST as isize;
                scratch.d.constval.value = Int32GetDatum(0);
                scratch.d.constval.isnull = false;
                ExprEvalPushStep(state, &raw const scratch);
            }

            /* Finally, examine the last comparison result */
            scratch.opcode = EEOP_ROWCOMPARE_FINAL as isize;
            scratch.d.rowcompare_final.cmptype = (*rcexpr).cmptype;
            ExprEvalPushStep(state, &raw const scratch);

            /* adjust jump targets */
            foreach!(lc, adjust_jumps, {
                let as_: *mut ExprEvalStep = (*state).steps.offset(*lfirst_int(lc) as isize);

                Assert!((*as_).opcode == EEOP_ROWCOMPARE_STEP as isize);
                Assert!((*as_).d.rowcompare_step.jumpdone == -1);
                Assert!((*as_).d.rowcompare_step.jumpnull == -1);

                /* jump to comparison evaluation */
                (*as_).d.rowcompare_step.jumpdone = (*state).steps_len - 1;
                /* jump to the following expression */
                (*as_).d.rowcompare_step.jumpnull = (*state).steps_len;
            });
        }

        T_CoalesceExpr => {
            let coalesce: *mut CoalesceExpr = node as *mut CoalesceExpr;
            let mut adjust_jumps: *mut List = NIL;
            let mut lc: *mut ListCell;

            /* We assume there's at least one arg */
            Assert!((*coalesce).args != NIL);

            /*
             * Prepare evaluation of all coalesced arguments, after each
             * one push a step that short-circuits if not null.
             */
            foreach!(lc, (*coalesce).args, {
                let e: *mut Expr = *lfirst(lc) as *mut Expr;

                /* evaluate argument, directly into result datum */
                ExecInitExprRec(e, state, resv, resnull);

                /* if it's not null, skip to end of COALESCE expr */
                scratch.opcode = EEOP_JUMP_IF_NOT_NULL as isize;
                scratch.d.jump.jumpdone = -1; /* adjust later */
                ExprEvalPushStep(state, &raw const scratch);

                adjust_jumps = lappend_int(adjust_jumps, (*state).steps_len - 1);
            });

            /*
             * No need to add a constant NULL return - we only can get to
             * the end of the expression if a NULL already is being
             * returned.
             */

            /* adjust jump targets */
            foreach!(lc, adjust_jumps, {
                let as_: *mut ExprEvalStep = (*state).steps.offset(*lfirst_int(lc) as isize);

                Assert!((*as_).opcode == EEOP_JUMP_IF_NOT_NULL as isize);
                Assert!((*as_).d.jump.jumpdone == -1);
                (*as_).d.jump.jumpdone = (*state).steps_len;
            });
        }

        T_MinMaxExpr => {
            let minmaxexpr: *mut MinMaxExpr = node as *mut MinMaxExpr;
            let nelems: c_int = list_length((*minmaxexpr).args);
            let typentry: *mut TypeCacheEntry;
            let finfo: *mut FmgrInfo;
            let fcinfo: FunctionCallInfo;
            let mut lc: *mut ListCell;
            let mut off: c_int;

            /* Look up the btree comparison function for the datatype */
            typentry = lookup_type_cache((*minmaxexpr).minmaxtype, TYPECACHE_CMP_PROC);
            if !OidIsValid((*typentry).cmp_proc) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_FUNCTION),
                    errmsg!(
                        "could not identify a comparison function for type %s",
                        format_type_be((*minmaxexpr).minmaxtype)
                    )
                );
            }

            /*
             * If we enforced permissions checks on index support
             * functions, we'd need to make a check here.  But the index
             * support machinery doesn't do that, and thus neither does
             * this code.
             */

            /* Perform function lookup */
            finfo = palloc0_object::<FmgrInfo>();
            fcinfo = palloc0(SizeForFunctionCallInfo(2)) as FunctionCallInfo;
            fmgr_info((*typentry).cmp_proc, finfo);
            fmgr_info_set_expr(node as *mut Node, finfo);
            InitFunctionCallInfoData(
                fcinfo,
                finfo,
                2,
                (*minmaxexpr).inputcollid,
                null_mut(),
                null_mut(),
            );

            scratch.opcode = EEOP_MINMAX as isize;
            /* allocate space to store arguments */
            scratch.d.minmax.values = palloc_array::<Datum>(nelems as Size);
            scratch.d.minmax.nulls = palloc_array::<bool>(nelems as Size);
            scratch.d.minmax.nelems = nelems;

            scratch.d.minmax.op = (*minmaxexpr).op;
            scratch.d.minmax.finfo = finfo;
            scratch.d.minmax.fcinfo_data = fcinfo;

            /* evaluate expressions into minmax->values/nulls */
            off = 0;
            foreach!(lc, (*minmaxexpr).args, {
                let e: *mut Expr = *lfirst(lc) as *mut Expr;

                ExecInitExprRec(
                    e,
                    state,
                    scratch.d.minmax.values.offset(off as isize),
                    scratch.d.minmax.nulls.offset(off as isize),
                );
                off += 1;
            });

            /* and push the final comparison */
            ExprEvalPushStep(state, &raw const scratch);
        }

        T_SQLValueFunction => {
            let svf: *mut SQLValueFunction = node as *mut SQLValueFunction;

            scratch.opcode = EEOP_SQLVALUEFUNCTION as isize;
            scratch.d.sqlvaluefunction.svf = svf;

            ExprEvalPushStep(state, &raw const scratch);
        }

        T_XmlExpr => {
            let xexpr: *mut XmlExpr = node as *mut XmlExpr;
            let nnamed: c_int = list_length((*xexpr).named_args);
            let nargs: c_int = list_length((*xexpr).args);
            let mut off: c_int;
            let mut arg: *mut ListCell;

            scratch.opcode = EEOP_XMLEXPR as isize;
            scratch.d.xmlexpr.xexpr = xexpr;

            /* allocate space for storing all the arguments */
            if nnamed != 0 {
                scratch.d.xmlexpr.named_argvalue = palloc_array::<Datum>(nnamed as Size);
                scratch.d.xmlexpr.named_argnull = palloc_array::<bool>(nnamed as Size);
            } else {
                scratch.d.xmlexpr.named_argvalue = null_mut();
                scratch.d.xmlexpr.named_argnull = null_mut();
            }

            if nargs != 0 {
                scratch.d.xmlexpr.argvalue = palloc_array::<Datum>(nargs as Size);
                scratch.d.xmlexpr.argnull = palloc_array::<bool>(nargs as Size);
            } else {
                scratch.d.xmlexpr.argvalue = null_mut();
                scratch.d.xmlexpr.argnull = null_mut();
            }

            /* prepare argument execution */
            off = 0;
            foreach!(arg, (*xexpr).named_args, {
                let e: *mut Expr = *lfirst(arg) as *mut Expr;

                ExecInitExprRec(
                    e,
                    state,
                    scratch.d.xmlexpr.named_argvalue.offset(off as isize),
                    scratch.d.xmlexpr.named_argnull.offset(off as isize),
                );
                off += 1;
            });

            off = 0;
            foreach!(arg, (*xexpr).args, {
                let e: *mut Expr = *lfirst(arg) as *mut Expr;

                ExecInitExprRec(
                    e,
                    state,
                    scratch.d.xmlexpr.argvalue.offset(off as isize),
                    scratch.d.xmlexpr.argnull.offset(off as isize),
                );
                off += 1;
            });

            /* and evaluate the actual XML expression */
            ExprEvalPushStep(state, &raw const scratch);
        }

        T_JsonValueExpr => {
            let jve: *mut JsonValueExpr = node as *mut JsonValueExpr;

            Assert!(!(*jve).raw_expr.is_null());
            ExecInitExprRec((*jve).raw_expr, state, resv, resnull);
            Assert!(!(*jve).formatted_expr.is_null());
            ExecInitExprRec((*jve).formatted_expr, state, resv, resnull);
        }

        T_JsonConstructorExpr => {
            let ctor: *mut JsonConstructorExpr = node as *mut JsonConstructorExpr;
            let args: *mut List = (*ctor).args;
            let mut lc: *mut ListCell;
            let nargs: c_int = list_length(args);
            let mut argno: c_int = 0;

            if !(*ctor).func.is_null() {
                ExecInitExprRec((*ctor).func, state, resv, resnull);
            } else if ((*ctor).type_ == JSCTOR_JSON_PARSE && !(*ctor).unique)
                || (*ctor).type_ == JSCTOR_JSON_SERIALIZE
            {
                /* Use the value of the first argument as result */
                ExecInitExprRec(*linitial(args) as *mut Expr, state, resv, resnull);
            } else {
                let jcstate: *mut JsonConstructorExprState;

                jcstate = palloc0_object::<JsonConstructorExprState>();

                scratch.opcode = EEOP_JSON_CONSTRUCTOR as isize;
                scratch.d.json_constructor.jcstate = jcstate;

                (*jcstate).constructor = ctor;
                (*jcstate).arg_values = palloc_array::<Datum>(nargs as Size);
                (*jcstate).arg_nulls = palloc_array::<bool>(nargs as Size);
                (*jcstate).arg_types = palloc_array::<Oid>(nargs as Size);
                (*jcstate).nargs = nargs;

                foreach!(lc, args, {
                    let arg: *mut Expr = *lfirst(lc) as *mut Expr;

                    *(*jcstate).arg_types.offset(argno as isize) = exprType(arg as *mut Node);

                    if IsA(arg, T_Const) {
                        /* Don't evaluate const arguments every round */
                        let con: *mut Const = arg as *mut Const;

                        *(*jcstate).arg_values.offset(argno as isize) = (*con).constvalue;
                        *(*jcstate).arg_nulls.offset(argno as isize) = (*con).constisnull;
                    } else {
                        ExecInitExprRec(
                            arg,
                            state,
                            (*jcstate).arg_values.offset(argno as isize),
                            (*jcstate).arg_nulls.offset(argno as isize),
                        );
                    }
                    argno += 1;
                });

                /* prepare type cache for datum_to_json[b]() */
                if (*ctor).type_ == JSCTOR_JSON_SCALAR {
                    let is_jsonb: bool =
                        (*(*(*ctor).returning).format).format_type == JS_FORMAT_JSONB;

                    /*
                     * sizeof(*jcstate->arg_type_cache): the element type is the
                     * header's anonymous struct, which bindgen names by position.
                     */
                    (*jcstate).arg_type_cache = palloc(
                        size_of::<JsonConstructorExprState__bindgen_ty_1>()
                            .wrapping_mul(nargs as usize),
                    )
                        as *mut JsonConstructorExprState__bindgen_ty_1;

                    let mut i: c_int = 0;
                    while i < nargs {
                        let mut category: JsonTypeCategory = 0; /* uninitialized in the C */
                        let mut outfuncid: Oid = InvalidOid; /* uninitialized in the C */
                        let typid: Oid = *(*jcstate).arg_types.offset(i as isize);

                        json_categorize_type(
                            typid,
                            is_jsonb,
                            &raw mut category,
                            &raw mut outfuncid,
                        );

                        (*(*jcstate).arg_type_cache.offset(i as isize)).outfuncid = outfuncid;
                        (*(*jcstate).arg_type_cache.offset(i as isize)).category =
                            category as c_int;
                        i += 1;
                    }
                }

                ExprEvalPushStep(state, &raw const scratch);
            }

            if !(*ctor).coercion.is_null() {
                let innermost_caseval: *mut Datum = (*state).innermost_caseval;
                let innermost_isnull: *mut bool = (*state).innermost_casenull;

                (*state).innermost_caseval = resv;
                (*state).innermost_casenull = resnull;

                ExecInitExprRec((*ctor).coercion, state, resv, resnull);

                (*state).innermost_caseval = innermost_caseval;
                (*state).innermost_casenull = innermost_isnull;
            }
        }

        T_JsonIsPredicate => {
            let pred: *mut JsonIsPredicate = node as *mut JsonIsPredicate;

            ExecInitExprRec((*pred).expr as *mut Expr, state, resv, resnull);

            scratch.opcode = EEOP_IS_JSON as isize;
            scratch.d.is_json.pred = pred;

            ExprEvalPushStep(state, &raw const scratch);
        }

        T_JsonExpr => {
            let jsexpr: *mut JsonExpr = castNode::<JsonExpr, Expr>(T_JsonExpr, node);

            /*
             * No need to initialize a full JsonExprState For
             * JSON_TABLE(), because the upstream caller tfuncFetchRows()
             * is only interested in the value of formatted_expr.
             */
            if (*jsexpr).op == JSON_TABLE_OP {
                ExecInitExprRec((*jsexpr).formatted_expr as *mut Expr, state, resv, resnull);
            } else {
                ExecInitJsonExpr(jsexpr, state, resv, resnull, &raw mut scratch);
            }
        }

        T_NullTest => {
            let ntest: *mut NullTest = node as *mut NullTest;

            if (*ntest).nulltesttype == IS_NULL {
                if (*ntest).argisrow {
                    scratch.opcode = EEOP_NULLTEST_ROWISNULL as isize;
                } else {
                    scratch.opcode = EEOP_NULLTEST_ISNULL as isize;
                }
            } else if (*ntest).nulltesttype == IS_NOT_NULL {
                if (*ntest).argisrow {
                    scratch.opcode = EEOP_NULLTEST_ROWISNOTNULL as isize;
                } else {
                    scratch.opcode = EEOP_NULLTEST_ISNOTNULL as isize;
                }
            } else {
                elog!(
                    ERROR,
                    "unrecognized nulltesttype: %d",
                    (*ntest).nulltesttype as c_int
                );
            }
            /* initialize cache in case it's a row test */
            scratch.d.nulltest_row.rowcache.cacheptr = null_mut();

            /* first evaluate argument into result variable */
            ExecInitExprRec((*ntest).arg, state, resv, resnull);

            /* then push the test of that argument */
            ExprEvalPushStep(state, &raw const scratch);
        }

        T_BooleanTest => {
            let btest: *mut BooleanTest = node as *mut BooleanTest;

            /*
             * Evaluate argument, directly into result datum.  That's ok,
             * because resv/resnull is definitely not used anywhere else,
             * and will get overwritten by the below EEOP_BOOLTEST_IS_*
             * step.
             */
            ExecInitExprRec((*btest).arg, state, resv, resnull);

            match (*btest).booltesttype {
                IS_TRUE => {
                    scratch.opcode = EEOP_BOOLTEST_IS_TRUE as isize;
                }
                IS_NOT_TRUE => {
                    scratch.opcode = EEOP_BOOLTEST_IS_NOT_TRUE as isize;
                }
                IS_FALSE => {
                    scratch.opcode = EEOP_BOOLTEST_IS_FALSE as isize;
                }
                IS_NOT_FALSE => {
                    scratch.opcode = EEOP_BOOLTEST_IS_NOT_FALSE as isize;
                }
                IS_UNKNOWN => {
                    /* Same as scalar IS NULL test */
                    scratch.opcode = EEOP_NULLTEST_ISNULL as isize;
                }
                IS_NOT_UNKNOWN => {
                    /* Same as scalar IS NOT NULL test */
                    scratch.opcode = EEOP_NULLTEST_ISNOTNULL as isize;
                }
                _ => {
                    elog!(
                        ERROR,
                        "unrecognized booltesttype: %d",
                        (*btest).booltesttype as c_int
                    );
                }
            }

            ExprEvalPushStep(state, &raw const scratch);
        }

        T_CoerceToDomain => {
            let ctest: *mut CoerceToDomain = node as *mut CoerceToDomain;

            ExecInitCoerceToDomain(&raw mut scratch, ctest, state, resv, resnull);
        }

        T_CoerceToDomainValue => {
            /*
             * Read from location identified by innermost_domainval.  Note
             * that innermost_domainval could be NULL, if we're compiling
             * a standalone domain check rather than one embedded in a
             * larger expression.  In that case we must read from
             * econtext->domainValue_datum.  We'll take care of that by
             * generating a specialized operation.
             */
            if (*state).innermost_domainval.is_null() {
                scratch.opcode = EEOP_DOMAIN_TESTVAL_EXT as isize;
            } else {
                scratch.opcode = EEOP_DOMAIN_TESTVAL as isize;
                /* we share instruction union variant with case testval */
                scratch.d.casetest.value = (*state).innermost_domainval;
                scratch.d.casetest.isnull = (*state).innermost_domainnull;
            }
            ExprEvalPushStep(state, &raw const scratch);
        }

        T_CurrentOfExpr => {
            scratch.opcode = EEOP_CURRENTOFEXPR as isize;
            ExprEvalPushStep(state, &raw const scratch);
        }

        T_NextValueExpr => {
            let nve: *mut NextValueExpr = node as *mut NextValueExpr;

            scratch.opcode = EEOP_NEXTVALUEEXPR as isize;
            scratch.d.nextvalueexpr.seqid = (*nve).seqid;
            scratch.d.nextvalueexpr.seqtypid = (*nve).typeId;

            ExprEvalPushStep(state, &raw const scratch);
        }

        T_ReturningExpr => {
            let rexpr: *mut ReturningExpr = node as *mut ReturningExpr;
            let retstep: c_int;

            /* Skip expression evaluation if OLD/NEW row doesn't exist */
            scratch.opcode = EEOP_RETURNINGEXPR as isize;
            scratch.d.returningexpr.nullflag = (if (*rexpr).retold {
                EEO_FLAG_OLD_IS_NULL
            } else {
                EEO_FLAG_NEW_IS_NULL
            }) as uint8;
            scratch.d.returningexpr.jumpdone = -1; /* set below */
            ExprEvalPushStep(state, &raw const scratch);
            retstep = (*state).steps_len - 1;

            /* Steps to evaluate expression to return */
            ExecInitExprRec((*rexpr).retexpr, state, resv, resnull);

            /* Jump target used if OLD/NEW row doesn't exist */
            (*(*state).steps.offset(retstep as isize))
                .d
                .returningexpr
                .jumpdone = (*state).steps_len;

            /* Update ExprState flags */
            if (*rexpr).retold {
                (*state).flags |= EEO_FLAG_HAS_OLD as uint8;
            } else {
                (*state).flags |= EEO_FLAG_HAS_NEW as uint8;
            }
        }

        _ => {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(node) as c_int);
        }
    }
}

/*
 * Add another expression evaluation step to ExprState->steps.
 *
 * Note that this potentially re-allocates es->steps, therefore no pointer
 * into that array may be used while the expression is still being built.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExprEvalPushStep(es: *mut ExprState, s: *const ExprEvalStep) {
    if (*es).steps_alloc == 0 {
        (*es).steps_alloc = 16;
        (*es).steps = palloc_array::<ExprEvalStep>((*es).steps_alloc as Size);
    } else if (*es).steps_alloc == (*es).steps_len {
        (*es).steps_alloc = (*es).steps_alloc.wrapping_mul(2);
        (*es).steps = repalloc(
            (*es).steps as *mut c_void,
            size_of::<ExprEvalStep>().wrapping_mul((*es).steps_alloc as usize),
        ) as *mut ExprEvalStep;
    }

    /* &es->steps[es->steps_len++] */
    let steps_len: c_int = (*es).steps_len;
    (*es).steps_len = steps_len.wrapping_add(1);
    memcpy(
        (*es).steps.offset(steps_len as isize) as *mut c_void,
        s as *const c_void,
        size_of::<ExprEvalStep>(),
    );
}

/*
 * Perform setup necessary for the evaluation of a function-like expression,
 * appending argument evaluation steps to the steps list in *state, and
 * setting up *scratch so it is ready to be pushed.
 *
 * *scratch is not pushed here, so that callers may override the opcode,
 * which is useful for function-like cases like DISTINCT.
 */
unsafe fn ExecInitFunc(
    scratch: *mut ExprEvalStep,
    node: *mut Expr,
    args: *mut List,
    funcid: Oid,
    inputcollid: Oid,
    state: *mut ExprState,
) {
    pg_func!(ExecInitFunc);
    let nargs: c_int = list_length(args);
    let aclresult: AclResult;
    let flinfo: *mut FmgrInfo;
    let fcinfo: FunctionCallInfo;
    let mut argno: c_int;
    let mut lc: *mut ListCell;

    /* Check permission to call function */
    aclresult = object_aclcheck(
        ProcedureRelationId as Oid,
        funcid,
        GetUserId(),
        ACL_EXECUTE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_FUNCTION, get_func_name(funcid));
    }
    InvokeFunctionExecuteHook(funcid);

    /*
     * Safety check on nargs.  Under normal circumstances this should never
     * fail, as parser should check sooner.  But possibly it might fail if
     * server has been compiled with FUNC_MAX_ARGS smaller than some functions
     * declared in pg_proc?
     */
    if nargs > FUNC_MAX_ARGS {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_ARGUMENTS),
            errmsg_plural!(
                "cannot pass more than %d argument to a function",
                "cannot pass more than %d arguments to a function",
                FUNC_MAX_ARGS as c_ulong,
                FUNC_MAX_ARGS
            )
        );
    }

    /* Allocate function lookup data and parameter workspace for this call */
    (*scratch).d.func.finfo = palloc0_object::<FmgrInfo>();
    (*scratch).d.func.fcinfo_data = palloc0(SizeForFunctionCallInfo(nargs)) as FunctionCallInfo;
    flinfo = (*scratch).d.func.finfo;
    fcinfo = (*scratch).d.func.fcinfo_data;

    /* Set up the primary fmgr lookup information */
    fmgr_info(funcid, flinfo);
    fmgr_info_set_expr(node as *mut Node, flinfo);

    /* Initialize function call parameter structure too */
    InitFunctionCallInfoData(
        fcinfo,
        flinfo,
        nargs as c_short,
        inputcollid,
        null_mut(),
        null_mut(),
    );

    /* Keep extra copies of this info to save an indirection at runtime */
    (*scratch).d.func.fn_addr = (*flinfo).fn_addr;
    (*scratch).d.func.nargs = nargs;

    /* We only support non-set functions here */
    if (*flinfo).fn_retset {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("set-valued function called in context that cannot accept a set"),
            if !(*state).parent.is_null() {
                executor_errposition((*(*state).parent).state, exprLocation(node as *mut Node))
            } else {
                0
            }
        );
    }

    /* Build code to evaluate arguments directly into the fcinfo struct */
    argno = 0;
    foreach!(lc, args, {
        let arg: *mut Expr = *lfirst(lc) as *mut Expr;

        if IsA(arg, T_Const) {
            /*
             * Don't evaluate const arguments every round; especially
             * interesting for constants in comparisons.
             */
            let con: *mut Const = arg as *mut Const;

            (*fcinfo_arg(fcinfo, argno as usize)).value = (*con).constvalue;
            (*fcinfo_arg(fcinfo, argno as usize)).isnull = (*con).constisnull;
        } else {
            ExecInitExprRec(
                arg,
                state,
                &raw mut (*fcinfo_arg(fcinfo, argno as usize)).value,
                &raw mut (*fcinfo_arg(fcinfo, argno as usize)).isnull,
            );
        }
        argno += 1;
    });

    /* Insert appropriate opcode depending on strictness and stats level */
    if pgstat_track_functions <= (*flinfo).fn_stats as c_int {
        if (*flinfo).fn_strict && nargs > 0 {
            /* Choose nargs optimized implementation if available. */
            if nargs == 1 {
                (*scratch).opcode = EEOP_FUNCEXPR_STRICT_1 as isize;
            } else if nargs == 2 {
                (*scratch).opcode = EEOP_FUNCEXPR_STRICT_2 as isize;
            } else {
                (*scratch).opcode = EEOP_FUNCEXPR_STRICT as isize;
            }
        } else {
            (*scratch).opcode = EEOP_FUNCEXPR as isize;
        }
    } else {
        if (*flinfo).fn_strict && nargs > 0 {
            (*scratch).opcode = EEOP_FUNCEXPR_STRICT_FUSAGE as isize;
        } else {
            (*scratch).opcode = EEOP_FUNCEXPR_FUSAGE as isize;
        }
    }
}

/*
 * Append the steps necessary for the evaluation of a SubPlan node to
 * ExprState->steps.
 *
 * subplan - SubPlan expression to evaluate
 * state - ExprState to whose ->steps to append the necessary operations
 * resv / resnull - where to store the result of the node into
 */
unsafe fn ExecInitSubPlanExpr(
    subplan: *mut SubPlan,
    state: *mut ExprState,
    resv: *mut Datum,
    resnull: *mut bool,
) {
    pg_func!(ExecInitSubPlanExpr);
    let mut scratch: ExprEvalStep = core::mem::zeroed();
    let sstate: *mut SubPlanState;
    let mut pvar: *mut ListCell;
    let mut l: *mut ListCell;

    if (*state).parent.is_null() {
        elog!(ERROR, "SubPlan found with no parent plan");
    }

    /*
     * Generate steps to evaluate input arguments for the subplan.
     *
     * We evaluate the argument expressions into resv/resnull, and then use
     * PARAM_SET to update the parameter. We do that, instead of evaluating
     * directly into the param, to avoid depending on the pointer value
     * remaining stable / being included in the generated expression. It's ok
     * to use resv/resnull for multiple params, as each parameter evaluation
     * is immediately followed by an EEOP_PARAM_SET (and thus are saved before
     * they could be overwritten again).
     *
     * Any calculation we have to do can be done in the parent econtext, since
     * the Param values don't need to have per-query lifetime.
     */
    Assert!(list_length((*subplan).parParam) == list_length((*subplan).args));
    forboth!(l, (*subplan).parParam, pvar, (*subplan).args, {
        let paramid: c_int = *lfirst_int(l);
        let arg: *mut Expr = *lfirst(pvar) as *mut Expr;

        ExecInitExprRec(arg, state, resv, resnull);

        scratch.opcode = EEOP_PARAM_SET as isize;
        scratch.resvalue = resv;
        scratch.resnull = resnull;
        scratch.d.param.paramid = paramid;
        /* paramtype's not actually used, but we might as well fill it */
        scratch.d.param.paramtype = exprType(arg as *mut Node);
        ExprEvalPushStep(state, &raw const scratch);
    });

    sstate = ExecInitSubPlan(subplan, (*state).parent);

    /* add SubPlanState nodes to state->parent->subPlan */
    (*(*state).parent).subPlan = lappend((*(*state).parent).subPlan, sstate as *mut c_void);

    scratch.opcode = EEOP_SUBPLAN as isize;
    scratch.resvalue = resv;
    scratch.resnull = resnull;
    scratch.d.subplan.sstate = sstate;

    ExprEvalPushStep(state, &raw const scratch);
}

/*
 * Add expression steps performing setup that's needed before any of the
 * main execution of the expression.
 */
unsafe fn ExecCreateExprSetupSteps(state: *mut ExprState, node: *mut Node) {
    let mut info: ExprSetupInfo = ExprSetupInfo {
        last_inner: 0,
        last_outer: 0,
        last_scan: 0,
        last_old: 0,
        last_new: 0,
        multiexpr_subplans: NIL,
    };

    /* Prescan to find out what we need. */
    expr_setup_walker(node, &raw mut info);

    /* And generate those steps. */
    ExecPushExprSetupSteps(state, &raw mut info);
}

/*
 * Add steps performing expression setup as indicated by "info".
 * This is useful when building an ExprState covering more than one expression.
 */
unsafe fn ExecPushExprSetupSteps(state: *mut ExprState, info: *mut ExprSetupInfo) {
    let mut scratch: ExprEvalStep = core::mem::zeroed();
    let mut lc: *mut ListCell;

    scratch.resvalue = null_mut();
    scratch.resnull = null_mut();

    /*
     * Add steps deforming the ExprState's inner/outer/scan/old/new slots as
     * much as required by any Vars appearing in the expression.
     */
    if (*info).last_inner > 0 {
        scratch.opcode = EEOP_INNER_FETCHSOME as isize;
        scratch.d.fetch.last_var = (*info).last_inner as c_int;
        scratch.d.fetch.fixed = false;
        scratch.d.fetch.kind = null();
        scratch.d.fetch.known_desc = null_mut();
        if ExecComputeSlotInfo(state, &raw mut scratch) {
            ExprEvalPushStep(state, &raw const scratch);
        }
    }
    if (*info).last_outer > 0 {
        scratch.opcode = EEOP_OUTER_FETCHSOME as isize;
        scratch.d.fetch.last_var = (*info).last_outer as c_int;
        scratch.d.fetch.fixed = false;
        scratch.d.fetch.kind = null();
        scratch.d.fetch.known_desc = null_mut();
        if ExecComputeSlotInfo(state, &raw mut scratch) {
            ExprEvalPushStep(state, &raw const scratch);
        }
    }
    if (*info).last_scan > 0 {
        scratch.opcode = EEOP_SCAN_FETCHSOME as isize;
        scratch.d.fetch.last_var = (*info).last_scan as c_int;
        scratch.d.fetch.fixed = false;
        scratch.d.fetch.kind = null();
        scratch.d.fetch.known_desc = null_mut();
        if ExecComputeSlotInfo(state, &raw mut scratch) {
            ExprEvalPushStep(state, &raw const scratch);
        }
    }
    if (*info).last_old > 0 {
        scratch.opcode = EEOP_OLD_FETCHSOME as isize;
        scratch.d.fetch.last_var = (*info).last_old as c_int;
        scratch.d.fetch.fixed = false;
        scratch.d.fetch.kind = null();
        scratch.d.fetch.known_desc = null_mut();
        if ExecComputeSlotInfo(state, &raw mut scratch) {
            ExprEvalPushStep(state, &raw const scratch);
        }
    }
    if (*info).last_new > 0 {
        scratch.opcode = EEOP_NEW_FETCHSOME as isize;
        scratch.d.fetch.last_var = (*info).last_new as c_int;
        scratch.d.fetch.fixed = false;
        scratch.d.fetch.kind = null();
        scratch.d.fetch.known_desc = null_mut();
        if ExecComputeSlotInfo(state, &raw mut scratch) {
            ExprEvalPushStep(state, &raw const scratch);
        }
    }

    /*
     * Add steps to execute any MULTIEXPR SubPlans appearing in the
     * expression.  We need to evaluate these before any of the Params
     * referencing their outputs are used, but after we've prepared for any
     * Var references they may contain.  (There cannot be cross-references
     * between MULTIEXPR SubPlans, so we needn't worry about their order.)
     */
    foreach!(lc, (*info).multiexpr_subplans, {
        let subplan: *mut SubPlan = *lfirst(lc) as *mut SubPlan;

        Assert!((*subplan).subLinkType == MULTIEXPR_SUBLINK);

        /* The result can be ignored, but we better put it somewhere */
        ExecInitSubPlanExpr(
            subplan,
            state,
            &raw mut (*state).resvalue,
            &raw mut (*state).resnull,
        );
    });
}

/*
 * expr_setup_walker: expression walker for ExecCreateExprSetupSteps
 */
unsafe extern "C" fn expr_setup_walker(node: *mut Node, info: *mut ExprSetupInfo) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        let variable: *mut Var = node as *mut Var;
        let attnum: AttrNumber = (*variable).varattno;

        match (*variable).varno {
            INNER_VAR => {
                (*info).last_inner = Max((*info).last_inner, attnum);
            }

            OUTER_VAR => {
                (*info).last_outer = Max((*info).last_outer, attnum);
            }

            /* INDEX_VAR is handled by default case */
            _ => {
                match (*variable).varreturningtype {
                    VAR_RETURNING_DEFAULT => {
                        (*info).last_scan = Max((*info).last_scan, attnum);
                    }
                    VAR_RETURNING_OLD => {
                        (*info).last_old = Max((*info).last_old, attnum);
                    }
                    VAR_RETURNING_NEW => {
                        (*info).last_new = Max((*info).last_new, attnum);
                    }
                    /* the C switch has no default */
                    _ => {}
                }
            }
        }
        return false;
    }

    /* Collect all MULTIEXPR SubPlans, too */
    if IsA(node, T_SubPlan) {
        let subplan: *mut SubPlan = node as *mut SubPlan;

        if (*subplan).subLinkType == MULTIEXPR_SUBLINK {
            (*info).multiexpr_subplans =
                lappend((*info).multiexpr_subplans, subplan as *mut c_void);
        }
    }

    /*
     * Don't examine the arguments or filters of Aggrefs or WindowFuncs,
     * because those do not represent expressions to be evaluated within the
     * calling expression's econtext.  GroupingFunc arguments are never
     * evaluated at all.
     */
    if IsA(node, T_Aggref) {
        return false;
    }
    if IsA(node, T_WindowFunc) {
        return false;
    }
    if IsA(node, T_GroupingFunc) {
        return false;
    }
    return expression_tree_walker(node, expr_setup_walker, info);
}

/*
 * Compute additional information for EEOP_*_FETCHSOME ops.
 *
 * The goal is to determine whether a slot is 'fixed', that is, every
 * evaluation of the expression will have the same type of slot, with an
 * equivalent descriptor.
 *
 * EEOP_OLD_FETCHSOME and EEOP_NEW_FETCHSOME are used to process RETURNING, if
 * OLD/NEW columns are referred to explicitly.  In both cases, the tuple
 * descriptor comes from the parent scan node, so we treat them the same as
 * EEOP_SCAN_FETCHSOME.
 *
 * Returns true if the deforming step is required, false otherwise.
 */
unsafe fn ExecComputeSlotInfo(state: *mut ExprState, op: *mut ExprEvalStep) -> bool {
    let parent: *mut PlanState = (*state).parent;
    let mut desc: TupleDesc = null_mut();
    let mut tts_ops: *const TupleTableSlotOps = null();
    let mut isfixed: bool = false;
    let opcode: ExprEvalOp = (*op).opcode as ExprEvalOp;

    Assert!(
        opcode == EEOP_INNER_FETCHSOME
            || opcode == EEOP_OUTER_FETCHSOME
            || opcode == EEOP_SCAN_FETCHSOME
            || opcode == EEOP_OLD_FETCHSOME
            || opcode == EEOP_NEW_FETCHSOME
    );

    if !(*op).d.fetch.known_desc.is_null() {
        desc = (*op).d.fetch.known_desc;
        tts_ops = (*op).d.fetch.kind;
        isfixed = !(*op).d.fetch.kind.is_null();
    } else if parent.is_null() {
        isfixed = false;
    } else if opcode == EEOP_INNER_FETCHSOME {
        let is: *mut PlanState = innerPlanState(parent);

        if (*parent).inneropsset && !(*parent).inneropsfixed {
            isfixed = false;
        } else if (*parent).inneropsset && !(*parent).innerops.is_null() {
            isfixed = true;
            tts_ops = (*parent).innerops;
            desc = ExecGetResultType(is);
        } else if !is.is_null() {
            tts_ops = ExecGetResultSlotOps(is, &raw mut isfixed);
            desc = ExecGetResultType(is);
        }
    } else if opcode == EEOP_OUTER_FETCHSOME {
        let os: *mut PlanState = outerPlanState(parent);

        if (*parent).outeropsset && !(*parent).outeropsfixed {
            isfixed = false;
        } else if (*parent).outeropsset && !(*parent).outerops.is_null() {
            isfixed = true;
            tts_ops = (*parent).outerops;
            desc = ExecGetResultType(os);
        } else if !os.is_null() {
            tts_ops = ExecGetResultSlotOps(os, &raw mut isfixed);
            desc = ExecGetResultType(os);
        }
    } else if opcode == EEOP_SCAN_FETCHSOME
        || opcode == EEOP_OLD_FETCHSOME
        || opcode == EEOP_NEW_FETCHSOME
    {
        desc = (*parent).scandesc;

        if !(*parent).scanops.is_null() {
            tts_ops = (*parent).scanops;
        }

        if (*parent).scanopsset {
            isfixed = (*parent).scanopsfixed;
        }
    }

    if isfixed && !desc.is_null() && !tts_ops.is_null() {
        (*op).d.fetch.fixed = true;
        (*op).d.fetch.kind = tts_ops;
        (*op).d.fetch.known_desc = desc;
    } else {
        (*op).d.fetch.fixed = false;
        (*op).d.fetch.kind = null();
        (*op).d.fetch.known_desc = null_mut();
    }

    /* if the slot is known to always virtual we never need to deform */
    if (*op).d.fetch.fixed && (*op).d.fetch.kind == &raw const TTSOpsVirtual {
        return false;
    }

    return true;
}

/*
 * Prepare step for the evaluation of a whole-row variable.
 * The caller still has to push the step.
 */
unsafe fn ExecInitWholeRowVar(
    scratch: *mut ExprEvalStep,
    variable: *mut Var,
    state: *mut ExprState,
) {
    let parent: *mut PlanState = (*state).parent;

    /* fill in all but the target */
    (*scratch).opcode = EEOP_WHOLEROW as isize;
    (*scratch).d.wholerow.var = variable;
    (*scratch).d.wholerow.first = true;
    (*scratch).d.wholerow.slow = false;
    (*scratch).d.wholerow.tupdesc = null_mut(); /* filled at runtime */
    (*scratch).d.wholerow.junkFilter = null_mut();

    /* update ExprState flags if Var refers to OLD/NEW */
    if (*variable).varreturningtype == VAR_RETURNING_OLD {
        (*state).flags |= EEO_FLAG_HAS_OLD as uint8;
    } else if (*variable).varreturningtype == VAR_RETURNING_NEW {
        (*state).flags |= EEO_FLAG_HAS_NEW as uint8;
    }

    /*
     * If the input tuple came from a subquery, it might contain "resjunk"
     * columns (such as GROUP BY or ORDER BY columns), which we don't want to
     * keep in the whole-row result.  We can get rid of such columns by
     * passing the tuple through a JunkFilter --- but to make one, we have to
     * lay our hands on the subquery's targetlist.  Fortunately, there are not
     * very many cases where this can happen, and we can identify all of them
     * by examining our parent PlanState.  We assume this is not an issue in
     * standalone expressions that don't have parent plans.  (Whole-row Vars
     * can occur in such expressions, but they will always be referencing
     * table rows.)
     */
    if !parent.is_null() {
        let mut subplan: *mut PlanState = null_mut();

        match nodeTag(parent) {
            T_SubqueryScanState => {
                subplan = (*(parent as *mut SubqueryScanState)).subplan;
            }
            T_CteScanState => {
                subplan = (*(parent as *mut CteScanState)).cteplanstate;
            }
            _ => {}
        }

        if !subplan.is_null() {
            let mut junk_filter_needed: bool = false;
            let mut tlist: *mut ListCell;

            /* Detect whether subplan tlist actually has any junk columns */
            foreach!(tlist, (*(*subplan).plan).targetlist, {
                let tle: *mut TargetEntry = *lfirst(tlist) as *mut TargetEntry;

                if (*tle).resjunk {
                    junk_filter_needed = true;
                    break;
                }
            });

            /* If so, build the junkfilter now */
            if junk_filter_needed {
                (*scratch).d.wholerow.junkFilter = ExecInitJunkFilter(
                    (*(*subplan).plan).targetlist,
                    ExecInitExtraTupleSlot((*parent).state, null_mut(), &raw const TTSOpsVirtual),
                );
            }
        }
    }
}

/*
 * Prepare evaluation of a SubscriptingRef expression.
 */
unsafe fn ExecInitSubscriptingRef(
    scratch: *mut ExprEvalStep,
    sbsref: *mut SubscriptingRef,
    state: *mut ExprState,
    resv: *mut Datum,
    resnull: *mut bool,
) {
    pg_func!(ExecInitSubscriptingRef);
    let isAssignment: bool = !(*sbsref).refassgnexpr.is_null();
    let nupper: c_int = list_length((*sbsref).refupperindexpr);
    let nlower: c_int = list_length((*sbsref).reflowerindexpr);
    let sbsroutines: *const SubscriptRoutines;
    let sbsrefstate: *mut SubscriptingRefState;
    let mut methods: SubscriptExecSteps = core::mem::zeroed(); /* uninitialized in the C */
    let mut ptr: *mut c_char;
    let mut adjust_jumps: *mut List = NIL;
    let mut lc: *mut ListCell;
    let mut i: c_int;

    /* Look up the subscripting support methods */
    sbsroutines = getSubscriptingRoutines((*sbsref).refcontainertype, null_mut());
    if sbsroutines.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "cannot subscript type %s because it does not support subscripting",
                format_type_be((*sbsref).refcontainertype)
            ),
            if !(*state).parent.is_null() {
                executor_errposition((*(*state).parent).state, exprLocation(sbsref as *mut Node))
            } else {
                0
            }
        );
    }

    /* Allocate sbsrefstate, with enough space for per-subscript arrays too */
    sbsrefstate = palloc0(
        MAXALIGN(size_of::<SubscriptingRefState>()).wrapping_add(
            (nupper.wrapping_add(nlower) as usize)
                .wrapping_mul(size_of::<Datum>().wrapping_add(2 * size_of::<bool>())),
        ),
    ) as *mut SubscriptingRefState;

    /* Fill constant fields of SubscriptingRefState */
    (*sbsrefstate).isassignment = isAssignment;
    (*sbsrefstate).numupper = nupper;
    (*sbsrefstate).numlower = nlower;
    /* Set up per-subscript arrays */
    ptr = (sbsrefstate as *mut c_char).add(MAXALIGN(size_of::<SubscriptingRefState>()));
    (*sbsrefstate).upperindex = ptr as *mut Datum;
    ptr = ptr.add((nupper as usize).wrapping_mul(size_of::<Datum>()));
    (*sbsrefstate).lowerindex = ptr as *mut Datum;
    ptr = ptr.add((nlower as usize).wrapping_mul(size_of::<Datum>()));
    (*sbsrefstate).upperprovided = ptr as *mut bool;
    ptr = ptr.add((nupper as usize).wrapping_mul(size_of::<bool>()));
    (*sbsrefstate).lowerprovided = ptr as *mut bool;
    ptr = ptr.add((nlower as usize).wrapping_mul(size_of::<bool>()));
    (*sbsrefstate).upperindexnull = ptr as *mut bool;
    ptr = ptr.add((nupper as usize).wrapping_mul(size_of::<bool>()));
    (*sbsrefstate).lowerindexnull = ptr as *mut bool;
    /* ptr += nlower * sizeof(bool); */

    /*
     * Let the container-type-specific code have a chance.  It must fill the
     * "methods" struct with function pointers for us to possibly use in
     * execution steps below; and it can optionally set up some data pointed
     * to by the workspace field.
     */
    memset(
        &raw mut methods as *mut c_void,
        0,
        size_of::<SubscriptExecSteps>(),
    );
    (*sbsroutines).exec_setup.unwrap_unchecked()(sbsref, sbsrefstate, &raw mut methods);

    /*
     * Evaluate array input.  It's safe to do so into resv/resnull, because we
     * won't use that as target for any of the other subexpressions, and it'll
     * be overwritten by the final EEOP_SBSREF_FETCH/ASSIGN step, which is
     * pushed last.
     */
    ExecInitExprRec((*sbsref).refexpr, state, resv, resnull);

    /*
     * If refexpr yields NULL, and the operation should be strict, then result
     * is NULL.  We can implement this with just JUMP_IF_NULL, since we
     * evaluated the array into the desired target location.
     */
    if !isAssignment && (*sbsroutines).fetch_strict {
        (*scratch).opcode = EEOP_JUMP_IF_NULL as isize;
        (*scratch).d.jump.jumpdone = -1; /* adjust later */
        ExprEvalPushStep(state, scratch);
        adjust_jumps = lappend_int(adjust_jumps, (*state).steps_len - 1);
    }

    /* Evaluate upper subscripts */
    i = 0;
    foreach!(lc, (*sbsref).refupperindexpr, {
        let e: *mut Expr = *lfirst(lc) as *mut Expr;

        /* When slicing, individual subscript bounds can be omitted */
        if e.is_null() {
            *(*sbsrefstate).upperprovided.offset(i as isize) = false;
            *(*sbsrefstate).upperindexnull.offset(i as isize) = true;
        } else {
            *(*sbsrefstate).upperprovided.offset(i as isize) = true;
            /* Each subscript is evaluated into appropriate array entry */
            ExecInitExprRec(
                e,
                state,
                (*sbsrefstate).upperindex.offset(i as isize),
                (*sbsrefstate).upperindexnull.offset(i as isize),
            );
        }
        i += 1;
    });

    /* Evaluate lower subscripts similarly */
    i = 0;
    foreach!(lc, (*sbsref).reflowerindexpr, {
        let e: *mut Expr = *lfirst(lc) as *mut Expr;

        /* When slicing, individual subscript bounds can be omitted */
        if e.is_null() {
            *(*sbsrefstate).lowerprovided.offset(i as isize) = false;
            *(*sbsrefstate).lowerindexnull.offset(i as isize) = true;
        } else {
            *(*sbsrefstate).lowerprovided.offset(i as isize) = true;
            /* Each subscript is evaluated into appropriate array entry */
            ExecInitExprRec(
                e,
                state,
                (*sbsrefstate).lowerindex.offset(i as isize),
                (*sbsrefstate).lowerindexnull.offset(i as isize),
            );
        }
        i += 1;
    });

    /* SBSREF_SUBSCRIPTS checks and converts all the subscripts at once */
    if methods.sbs_check_subscripts.is_some() {
        (*scratch).opcode = EEOP_SBSREF_SUBSCRIPTS as isize;
        (*scratch).d.sbsref_subscript.subscriptfunc = methods.sbs_check_subscripts;
        (*scratch).d.sbsref_subscript.state = sbsrefstate;
        (*scratch).d.sbsref_subscript.jumpdone = -1; /* adjust later */
        ExprEvalPushStep(state, scratch);
        adjust_jumps = lappend_int(adjust_jumps, (*state).steps_len - 1);
    }

    if isAssignment {
        let save_innermost_caseval: *mut Datum;
        let save_innermost_casenull: *mut bool;

        /* Check for unimplemented methods */
        if methods.sbs_assign.is_none() {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "type %s does not support subscripted assignment",
                    format_type_be((*sbsref).refcontainertype)
                )
            );
        }

        /*
         * We might have a nested-assignment situation, in which the
         * refassgnexpr is itself a FieldStore or SubscriptingRef that needs
         * to obtain and modify the previous value of the array element or
         * slice being replaced.  If so, we have to extract that value from
         * the array and pass it down via the CaseTestExpr mechanism.  It's
         * safe to reuse the CASE mechanism because there cannot be a CASE
         * between here and where the value would be needed, and an array
         * assignment can't be within a CASE either.  (So saving and restoring
         * innermost_caseval is just paranoia, but let's do it anyway.)
         *
         * Since fetching the old element might be a nontrivial expense, do it
         * only if the argument actually needs it.
         */
        if isAssignmentIndirectionExpr((*sbsref).refassgnexpr) {
            if methods.sbs_fetch_old.is_none() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "type %s does not support subscripted assignment",
                        format_type_be((*sbsref).refcontainertype)
                    )
                );
            }
            (*scratch).opcode = EEOP_SBSREF_OLD as isize;
            (*scratch).d.sbsref.subscriptfunc = methods.sbs_fetch_old;
            (*scratch).d.sbsref.state = sbsrefstate;
            ExprEvalPushStep(state, scratch);
        }

        /* SBSREF_OLD puts extracted value into prevvalue/prevnull */
        save_innermost_caseval = (*state).innermost_caseval;
        save_innermost_casenull = (*state).innermost_casenull;
        (*state).innermost_caseval = &raw mut (*sbsrefstate).prevvalue;
        (*state).innermost_casenull = &raw mut (*sbsrefstate).prevnull;

        /* evaluate replacement value into replacevalue/replacenull */
        ExecInitExprRec(
            (*sbsref).refassgnexpr,
            state,
            &raw mut (*sbsrefstate).replacevalue,
            &raw mut (*sbsrefstate).replacenull,
        );

        (*state).innermost_caseval = save_innermost_caseval;
        (*state).innermost_casenull = save_innermost_casenull;

        /* and perform the assignment */
        (*scratch).opcode = EEOP_SBSREF_ASSIGN as isize;
        (*scratch).d.sbsref.subscriptfunc = methods.sbs_assign;
        (*scratch).d.sbsref.state = sbsrefstate;
        ExprEvalPushStep(state, scratch);
    } else {
        /* array fetch is much simpler */
        (*scratch).opcode = EEOP_SBSREF_FETCH as isize;
        (*scratch).d.sbsref.subscriptfunc = methods.sbs_fetch;
        (*scratch).d.sbsref.state = sbsrefstate;
        ExprEvalPushStep(state, scratch);
    }

    /* adjust jump targets */
    foreach!(lc, adjust_jumps, {
        let as_: *mut ExprEvalStep = (*state).steps.offset(*lfirst_int(lc) as isize);

        if (*as_).opcode == EEOP_SBSREF_SUBSCRIPTS as isize {
            Assert!((*as_).d.sbsref_subscript.jumpdone == -1);
            (*as_).d.sbsref_subscript.jumpdone = (*state).steps_len;
        } else {
            Assert!((*as_).opcode == EEOP_JUMP_IF_NULL as isize);
            Assert!((*as_).d.jump.jumpdone == -1);
            (*as_).d.jump.jumpdone = (*state).steps_len;
        }
    });
}

/*
 * Helper for preparing SubscriptingRef expressions for evaluation: is expr
 * a nested FieldStore or SubscriptingRef that needs the old element value
 * passed down?
 *
 * (We could use this in FieldStore too, but in that case passing the old
 * value is so cheap there's no need.)
 *
 * Note: it might seem that this needs to recurse, but in most cases it does
 * not; the CaseTestExpr, if any, will be directly the arg or refexpr of the
 * top-level node.  Nested-assignment situations give rise to expression
 * trees in which each level of assignment has its own CaseTestExpr, and the
 * recursive structure appears within the newvals or refassgnexpr field.
 * There is an exception, though: if the array is an array-of-domain, we will
 * have a CoerceToDomain or RelabelType as the refassgnexpr, and we need to
 * be able to look through that.
 */
unsafe fn isAssignmentIndirectionExpr(expr: *mut Expr) -> bool {
    if expr.is_null() {
        return false; /* just paranoia */
    }
    if IsA(expr, T_FieldStore) {
        let fstore: *mut FieldStore = expr as *mut FieldStore;

        if !(*fstore).arg.is_null() && IsA((*fstore).arg, T_CaseTestExpr) {
            return true;
        }
    } else if IsA(expr, T_SubscriptingRef) {
        let sbsRef: *mut SubscriptingRef = expr as *mut SubscriptingRef;

        if !(*sbsRef).refexpr.is_null() && IsA((*sbsRef).refexpr, T_CaseTestExpr) {
            return true;
        }
    } else if IsA(expr, T_CoerceToDomain) {
        let cd: *mut CoerceToDomain = expr as *mut CoerceToDomain;

        return isAssignmentIndirectionExpr((*cd).arg);
    } else if IsA(expr, T_RelabelType) {
        let r: *mut RelabelType = expr as *mut RelabelType;

        return isAssignmentIndirectionExpr((*r).arg);
    }
    return false;
}

/*
 * Prepare evaluation of a CoerceToDomain expression.
 */
unsafe fn ExecInitCoerceToDomain(
    scratch: *mut ExprEvalStep,
    ctest: *mut CoerceToDomain,
    state: *mut ExprState,
    resv: *mut Datum,
    resnull: *mut bool,
) {
    pg_func!(ExecInitCoerceToDomain);
    let constraint_ref: *mut DomainConstraintRef;
    let mut domainval: *mut Datum = null_mut();
    let mut domainnull: *mut bool = null_mut();
    let mut l: *mut ListCell;
    let mut skipjumps: *mut List = NIL;

    (*scratch).d.domaincheck.resulttype = (*ctest).resulttype;
    /* we'll allocate workspace only if needed */
    (*scratch).d.domaincheck.checkvalue = null_mut();
    (*scratch).d.domaincheck.checknull = null_mut();
    (*scratch).d.domaincheck.escontext = (*state).escontext;

    /*
     * Evaluate argument - it's fine to directly store it into resv/resnull,
     * if there's constraint failures there'll be errors, otherwise it's what
     * needs to be returned.
     */
    ExecInitExprRec((*ctest).arg, state, resv, resnull);

    /*
     * Note: if the argument is of varlena type, it could be a R/W expanded
     * object.  We want to return the R/W pointer as the final result, but we
     * have to pass a R/O pointer as the value to be tested by any functions
     * in check expressions.  We don't bother to emit a MAKE_READONLY step
     * unless there's actually at least one check expression, though.  Until
     * we've tested that, domainval/domainnull are NULL.
     */

    /*
     * Collect the constraints associated with the domain.
     *
     * Note: before PG v10 we'd recheck the set of constraints during each
     * evaluation of the expression.  Now we bake them into the ExprState
     * during executor initialization.  That means we don't need typcache.c to
     * provide compiled exprs.
     */
    constraint_ref = palloc_object::<DomainConstraintRef>();
    InitDomainConstraintRef(
        (*ctest).resulttype,
        constraint_ref,
        CurrentMemoryContext,
        false,
    );

    /*
     * Compile code to check each domain constraint.  NOTNULL constraints can
     * just be applied on the resv/resnull value, but for CHECK constraints we
     * need more pushups.
     */
    foreach!(l, (*constraint_ref).constraints, {
        let con: *mut DomainConstraintState = *lfirst(l) as *mut DomainConstraintState;
        let save_innermost_domainval: *mut Datum;
        let save_innermost_domainnull: *mut bool;

        (*scratch).d.domaincheck.constraintname = (*con).name;

        /*
         * If this CoerceToDomain is being evaluated softly and its argument,
         * or a constraint checked before this one, has already failed, the
         * result is going to be discarded, so don't check the remaining
         * constraints against it; doing so might throw a hard error or
         * overwrite the saved error.
         */
        if !(*state).escontext.is_null() {
            let mut jump: ExprEvalStep = core::mem::zeroed();

            jump.opcode = EEOP_JUMP_IF_NULL as isize;
            jump.resnull = &raw mut (*(*state).escontext).error_occurred;
            jump.d.jump.jumpdone = -1; /* set below */
            skipjumps = lappend_int(skipjumps, (*state).steps_len);
            ExprEvalPushStep(state, &raw const jump);
        }

        match (*con).constrainttype {
            DOM_CONSTRAINT_NOTNULL => {
                (*scratch).opcode = EEOP_DOMAIN_NOTNULL as isize;
                ExprEvalPushStep(state, scratch);
            }
            DOM_CONSTRAINT_CHECK => {
                /* Allocate workspace for CHECK output if we didn't yet */
                if (*scratch).d.domaincheck.checkvalue.is_null() {
                    (*scratch).d.domaincheck.checkvalue = palloc_object::<Datum>();
                    (*scratch).d.domaincheck.checknull = palloc_object::<bool>();
                }

                /*
                 * If first time through, determine where CoerceToDomainValue
                 * nodes should read from.
                 */
                if domainval.is_null() {
                    /*
                     * Since value might be read multiple times, force to R/O
                     * - but only if it could be an expanded datum.
                     */
                    if get_typlen((*ctest).resulttype) as c_int == -1 {
                        let mut scratch2: ExprEvalStep = core::mem::zeroed();

                        /* Yes, so make output workspace for MAKE_READONLY */
                        domainval = palloc_object::<Datum>();
                        domainnull = palloc_object::<bool>();

                        /* Emit MAKE_READONLY */
                        scratch2.opcode = EEOP_MAKE_READONLY as isize;
                        scratch2.resvalue = domainval;
                        scratch2.resnull = domainnull;
                        scratch2.d.make_readonly.value = resv;
                        scratch2.d.make_readonly.isnull = resnull;
                        ExprEvalPushStep(state, &raw const scratch2);
                    } else {
                        /* No, so it's fine to read from resv/resnull */
                        domainval = resv;
                        domainnull = resnull;
                    }
                }

                /*
                 * Set up value to be returned by CoerceToDomainValue nodes.
                 * We must save and restore innermost_domainval/null fields,
                 * in case this node is itself within a check expression for
                 * another domain.
                 */
                save_innermost_domainval = (*state).innermost_domainval;
                save_innermost_domainnull = (*state).innermost_domainnull;
                (*state).innermost_domainval = domainval;
                (*state).innermost_domainnull = domainnull;

                /* evaluate check expression value */
                ExecInitExprRec(
                    (*con).check_expr,
                    state,
                    (*scratch).d.domaincheck.checkvalue,
                    (*scratch).d.domaincheck.checknull,
                );

                (*state).innermost_domainval = save_innermost_domainval;
                (*state).innermost_domainnull = save_innermost_domainnull;

                /* now test result */
                (*scratch).opcode = EEOP_DOMAIN_CHECK as isize;
                ExprEvalPushStep(state, scratch);
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized constraint type: %d",
                    (*con).constrainttype as c_int
                );
            }
        }
    });

    /* Now that we know where the constraint steps end, fix up the jumps. */
    foreach_int!(jumpno, jumpno__state, skipjumps, {
        (*(*state).steps.offset(jumpno as isize)).d.jump.jumpdone = (*state).steps_len;
    });
}

/*
 * Build transition/combine function invocations for all aggregate transition
 * / combination function invocations in a grouping sets phase. This has to
 * invoke all sort based transitions in a phase (if doSort is true), all hash
 * based transitions (if doHash is true), or both (both true).
 *
 * The resulting expression will, for each set of transition values, first
 * check for filters, evaluate aggregate input, check that that input is not
 * NULL for a strict transition function, and then finally invoke the
 * transition for each of the concurrently computed grouping sets.
 *
 * If nullcheck is true, the generated code will check for a NULL pointer to
 * the array of AggStatePerGroup, and skip evaluation if so.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBuildAggTrans(
    aggstate: *mut AggState,
    phase: AggStatePerPhase,
    doSort: bool,
    doHash: bool,
    nullcheck: bool,
) -> *mut ExprState {
    let state: *mut ExprState = makeNode::<ExprState>(T_ExprState);
    let parent: *mut PlanState = &raw mut (*aggstate).ss.ps;
    let mut scratch: ExprEvalStep = core::mem::zeroed();
    let isCombine: bool = DO_AGGSPLIT_COMBINE((*aggstate).aggsplit);
    let mut deform: ExprSetupInfo = ExprSetupInfo {
        last_inner: 0,
        last_outer: 0,
        last_scan: 0,
        last_old: 0,
        last_new: 0,
        multiexpr_subplans: NIL,
    };

    (*state).expr = aggstate as *mut Expr;
    (*state).parent = parent;

    scratch.resvalue = &raw mut (*state).resvalue;
    scratch.resnull = &raw mut (*state).resnull;

    /*
     * First figure out which slots, and how many columns from each, we're
     * going to need.
     */
    {
        let mut transno: c_int = 0;
        while transno < (*aggstate).numtrans {
            let pertrans: AggStatePerTrans = (*aggstate).pertrans.offset(transno as isize);

            expr_setup_walker(
                (*(*pertrans).aggref).aggdirectargs as *mut Node,
                &raw mut deform,
            );
            expr_setup_walker((*(*pertrans).aggref).args as *mut Node, &raw mut deform);
            expr_setup_walker((*(*pertrans).aggref).aggorder as *mut Node, &raw mut deform);
            expr_setup_walker(
                (*(*pertrans).aggref).aggdistinct as *mut Node,
                &raw mut deform,
            );
            expr_setup_walker(
                (*(*pertrans).aggref).aggfilter as *mut Node,
                &raw mut deform,
            );
            transno += 1;
        }
    }
    ExecPushExprSetupSteps(state, &raw mut deform);

    /*
     * Emit instructions for each transition value / grouping set combination.
     */
    {
        let mut transno: c_int = 0;
        while transno < (*aggstate).numtrans {
            let pertrans: AggStatePerTrans = (*aggstate).pertrans.offset(transno as isize);
            let trans_fcinfo: FunctionCallInfo = (*pertrans).transfn_fcinfo;
            let mut adjust_bailout: *mut List = NIL;
            let mut strictargs: *mut NullableDatum = null_mut();
            let mut strictnulls: *mut bool = null_mut();
            let mut argno: c_int;
            let mut bail: *mut ListCell;

            /*
             * If filter present, emit. Do so before evaluating the input, to
             * avoid potentially unneeded computations, or even worse, unintended
             * side-effects.  When combining, all the necessary filtering has
             * already been done.
             */
            if !(*(*pertrans).aggref).aggfilter.is_null() && !isCombine {
                /* evaluate filter expression */
                ExecInitExprRec(
                    (*(*pertrans).aggref).aggfilter,
                    state,
                    &raw mut (*state).resvalue,
                    &raw mut (*state).resnull,
                );
                /* and jump out if false */
                scratch.opcode = EEOP_JUMP_IF_NOT_TRUE as isize;
                scratch.d.jump.jumpdone = -1; /* adjust later */
                ExprEvalPushStep(state, &raw const scratch);
                adjust_bailout = lappend_int(adjust_bailout, (*state).steps_len - 1);
            }

            /*
             * Evaluate arguments to aggregate/combine function.
             */
            argno = 0;
            if isCombine {
                /*
                 * Combining two aggregate transition values. Instead of directly
                 * coming from a tuple the input is a, potentially deserialized,
                 * transition value.
                 */
                let source_tle: *mut TargetEntry;

                Assert!((*pertrans).numSortCols == 0);
                Assert!(list_length((*(*pertrans).aggref).args) == 1);

                strictargs = fcinfo_arg(trans_fcinfo, 1);
                source_tle = *linitial((*(*pertrans).aggref).args) as *mut TargetEntry;

                /*
                 * deserialfn_oid will be set if we must deserialize the input
                 * state before calling the combine function.
                 */
                if !OidIsValid((*pertrans).deserialfn_oid) {
                    /*
                     * Start from 1, since the 0th arg will be the transition
                     * value
                     */
                    ExecInitExprRec(
                        (*source_tle).expr,
                        state,
                        &raw mut (*fcinfo_arg(trans_fcinfo, (argno + 1) as usize)).value,
                        &raw mut (*fcinfo_arg(trans_fcinfo, (argno + 1) as usize)).isnull,
                    );
                } else {
                    let ds_fcinfo: FunctionCallInfo = (*pertrans).deserialfn_fcinfo;

                    /* evaluate argument */
                    ExecInitExprRec(
                        (*source_tle).expr,
                        state,
                        &raw mut (*fcinfo_arg(ds_fcinfo, 0)).value,
                        &raw mut (*fcinfo_arg(ds_fcinfo, 0)).isnull,
                    );

                    /* Dummy second argument for type-safety reasons */
                    (*fcinfo_arg(ds_fcinfo, 1)).value = PointerGetDatum(null::<c_void>());
                    (*fcinfo_arg(ds_fcinfo, 1)).isnull = false;

                    /*
                     * Don't call a strict deserialization function with NULL
                     * input
                     */
                    if (*pertrans).deserialfn.fn_strict {
                        scratch.opcode = EEOP_AGG_STRICT_DESERIALIZE as isize;
                    } else {
                        scratch.opcode = EEOP_AGG_DESERIALIZE as isize;
                    }

                    scratch.d.agg_deserialize.fcinfo_data = ds_fcinfo;
                    scratch.d.agg_deserialize.jumpnull = -1; /* adjust later */
                    scratch.resvalue =
                        &raw mut (*fcinfo_arg(trans_fcinfo, (argno + 1) as usize)).value;
                    scratch.resnull =
                        &raw mut (*fcinfo_arg(trans_fcinfo, (argno + 1) as usize)).isnull;

                    ExprEvalPushStep(state, &raw const scratch);
                    /* don't add an adjustment unless the function is strict */
                    if (*pertrans).deserialfn.fn_strict {
                        adjust_bailout = lappend_int(adjust_bailout, (*state).steps_len - 1);
                    }

                    /* restore normal settings of scratch fields */
                    scratch.resvalue = &raw mut (*state).resvalue;
                    scratch.resnull = &raw mut (*state).resnull;
                }
                argno += 1;

                Assert!((*pertrans).numInputs == argno);
            } else if !(*pertrans).aggsortrequired {
                let mut arg: *mut ListCell;

                /*
                 * Normal transition function without ORDER BY / DISTINCT or with
                 * ORDER BY / DISTINCT but the planner has given us pre-sorted
                 * input.
                 */
                strictargs = fcinfo_arg(trans_fcinfo, 1);

                foreach!(arg, (*(*pertrans).aggref).args, {
                    let source_tle: *mut TargetEntry = *lfirst(arg) as *mut TargetEntry;

                    /*
                     * Don't initialize args for any ORDER BY clause that might
                     * exist in a presorted aggregate.
                     */
                    if argno == (*pertrans).numTransInputs {
                        break;
                    }

                    /*
                     * Start from 1, since the 0th arg will be the transition
                     * value
                     */
                    ExecInitExprRec(
                        (*source_tle).expr,
                        state,
                        &raw mut (*fcinfo_arg(trans_fcinfo, (argno + 1) as usize)).value,
                        &raw mut (*fcinfo_arg(trans_fcinfo, (argno + 1) as usize)).isnull,
                    );
                    argno += 1;
                });
                Assert!((*pertrans).numTransInputs == argno);
            } else if (*pertrans).numInputs == 1 && (*pertrans).numSortCols == 1 {
                /*
                 * Non-presorted DISTINCT and/or ORDER BY case, with a single
                 * input column sorted on a single key.
                 */
                let source_tle: *mut TargetEntry =
                    *linitial((*(*pertrans).aggref).args) as *mut TargetEntry;

                Assert!(list_length((*(*pertrans).aggref).args) == 1);

                ExecInitExprRec(
                    (*source_tle).expr,
                    state,
                    &raw mut (*state).resvalue,
                    &raw mut (*state).resnull,
                );
                strictnulls = &raw mut (*state).resnull;
                argno += 1;

                Assert!((*pertrans).numInputs == argno);
            } else {
                /*
                 * Non-presorted DISTINCT and/or ORDER BY case, with multiple
                 * input columns or sort keys.
                 */
                let values: *mut Datum = (*(*pertrans).sortslot).tts_values;
                let nulls: *mut bool = (*(*pertrans).sortslot).tts_isnull;
                let mut arg: *mut ListCell;

                strictnulls = nulls;

                foreach!(arg, (*(*pertrans).aggref).args, {
                    let source_tle: *mut TargetEntry = *lfirst(arg) as *mut TargetEntry;

                    ExecInitExprRec(
                        (*source_tle).expr,
                        state,
                        values.offset(argno as isize),
                        nulls.offset(argno as isize),
                    );
                    argno += 1;
                });
                Assert!((*pertrans).numInputs == argno);
            }

            /*
             * For a strict transfn, nothing happens when there's a NULL input; we
             * just keep the prior transValue. This is true for both plain and
             * sorted/distinct aggregates.
             */
            if (*(*trans_fcinfo).flinfo).fn_strict && (*pertrans).numTransInputs > 0 {
                if !strictnulls.is_null() {
                    scratch.opcode = EEOP_AGG_STRICT_INPUT_CHECK_NULLS as isize;
                } else if !strictargs.is_null() && (*pertrans).numTransInputs == 1 {
                    scratch.opcode = EEOP_AGG_STRICT_INPUT_CHECK_ARGS_1 as isize;
                } else {
                    scratch.opcode = EEOP_AGG_STRICT_INPUT_CHECK_ARGS as isize;
                }
                scratch.d.agg_strict_input_check.nulls = strictnulls;
                scratch.d.agg_strict_input_check.args = strictargs;
                scratch.d.agg_strict_input_check.jumpnull = -1; /* adjust later */
                scratch.d.agg_strict_input_check.nargs = (*pertrans).numTransInputs;
                ExprEvalPushStep(state, &raw const scratch);
                adjust_bailout = lappend_int(adjust_bailout, (*state).steps_len - 1);
            }

            /* Handle DISTINCT aggregates which have pre-sorted input */
            if (*pertrans).numDistinctCols > 0 && !(*pertrans).aggsortrequired {
                if (*pertrans).numDistinctCols > 1 {
                    scratch.opcode = EEOP_AGG_PRESORTED_DISTINCT_MULTI as isize;
                } else {
                    scratch.opcode = EEOP_AGG_PRESORTED_DISTINCT_SINGLE as isize;
                }

                scratch.d.agg_presorted_distinctcheck.pertrans = pertrans;
                scratch.d.agg_presorted_distinctcheck.jumpdistinct = -1; /* adjust later */
                ExprEvalPushStep(state, &raw const scratch);
                adjust_bailout = lappend_int(adjust_bailout, (*state).steps_len - 1);
            }

            /*
             * Call transition function (once for each concurrently evaluated
             * grouping set). Do so for both sort and hash based computations, as
             * applicable.
             */
            if doSort {
                let processGroupingSets: c_int = Max((*phase).numsets, 1);
                let mut setoff: c_int = 0;

                let mut setno: c_int = 0;
                while setno < processGroupingSets {
                    ExecBuildAggTransCall(
                        state,
                        aggstate,
                        &raw mut scratch,
                        trans_fcinfo,
                        pertrans,
                        transno,
                        setno,
                        setoff,
                        false,
                        nullcheck,
                    );
                    setoff += 1;
                    setno += 1;
                }
            }

            if doHash {
                let numHashes: c_int = (*aggstate).num_hashes;
                let mut setoff: c_int;

                /* in MIXED mode, there'll be preceding transition values */
                if (*aggstate).aggstrategy != AGG_HASHED {
                    setoff = (*aggstate).maxsets;
                } else {
                    setoff = 0;
                }

                let mut setno: c_int = 0;
                while setno < numHashes {
                    ExecBuildAggTransCall(
                        state,
                        aggstate,
                        &raw mut scratch,
                        trans_fcinfo,
                        pertrans,
                        transno,
                        setno,
                        setoff,
                        true,
                        nullcheck,
                    );
                    setoff += 1;
                    setno += 1;
                }
            }

            /* adjust early bail out jump target(s) */
            foreach!(bail, adjust_bailout, {
                let as_: *mut ExprEvalStep = (*state).steps.offset(*lfirst_int(bail) as isize);

                if (*as_).opcode == EEOP_JUMP_IF_NOT_TRUE as isize {
                    Assert!((*as_).d.jump.jumpdone == -1);
                    (*as_).d.jump.jumpdone = (*state).steps_len;
                } else if (*as_).opcode == EEOP_AGG_STRICT_INPUT_CHECK_ARGS as isize
                    || (*as_).opcode == EEOP_AGG_STRICT_INPUT_CHECK_ARGS_1 as isize
                    || (*as_).opcode == EEOP_AGG_STRICT_INPUT_CHECK_NULLS as isize
                {
                    Assert!((*as_).d.agg_strict_input_check.jumpnull == -1);
                    (*as_).d.agg_strict_input_check.jumpnull = (*state).steps_len;
                } else if (*as_).opcode == EEOP_AGG_STRICT_DESERIALIZE as isize {
                    Assert!((*as_).d.agg_deserialize.jumpnull == -1);
                    (*as_).d.agg_deserialize.jumpnull = (*state).steps_len;
                } else if (*as_).opcode == EEOP_AGG_PRESORTED_DISTINCT_SINGLE as isize
                    || (*as_).opcode == EEOP_AGG_PRESORTED_DISTINCT_MULTI as isize
                {
                    Assert!((*as_).d.agg_presorted_distinctcheck.jumpdistinct == -1);
                    (*as_).d.agg_presorted_distinctcheck.jumpdistinct = (*state).steps_len;
                } else {
                    Assert!(false);
                }
            });
            transno += 1;
        }
    }

    scratch.resvalue = null_mut();
    scratch.resnull = null_mut();
    scratch.opcode = EEOP_DONE_NO_RETURN as isize;
    ExprEvalPushStep(state, &raw const scratch);

    ExecReadyExpr(state);

    return state;
}

/*
 * Build transition/combine function invocation for a single transition
 * value. This is separated from ExecBuildAggTrans() because there are
 * multiple callsites (hash and sort in some grouping set cases).
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ExecBuildAggTransCall(
    state: *mut ExprState,
    aggstate: *mut AggState,
    scratch: *mut ExprEvalStep,
    fcinfo: FunctionCallInfo,
    pertrans: AggStatePerTrans,
    transno: c_int,
    setno: c_int,
    setoff: c_int,
    ishash: bool,
    nullcheck: bool,
) {
    let aggcontext: *mut ExprContext;
    let mut adjust_jumpnull: c_int = -1;

    if ishash {
        aggcontext = (*aggstate).hashcontext;
    } else {
        aggcontext = *(*aggstate).aggcontexts.offset(setno as isize);
    }

    /* add check for NULL pointer? */
    if nullcheck {
        (*scratch).opcode = EEOP_AGG_PLAIN_PERGROUP_NULLCHECK as isize;
        (*scratch).d.agg_plain_pergroup_nullcheck.setoff = setoff;
        /* adjust later */
        (*scratch).d.agg_plain_pergroup_nullcheck.jumpnull = -1;
        ExprEvalPushStep(state, scratch);
        adjust_jumpnull = (*state).steps_len - 1;
    }

    /*
     * Determine appropriate transition implementation.
     *
     * For non-ordered aggregates and ORDER BY / DISTINCT aggregates with
     * presorted input:
     *
     * If the initial value for the transition state doesn't exist in the
     * pg_aggregate table then we will let the first non-NULL value returned
     * from the outer procNode become the initial value. (This is useful for
     * aggregates like max() and min().) The noTransValue flag signals that we
     * need to do so. If true, generate a
     * EEOP_AGG_INIT_STRICT_PLAIN_TRANS{,_BYVAL} step. This step also needs to
     * do the work described next:
     *
     * If the function is strict, but does have an initial value, choose
     * EEOP_AGG_STRICT_PLAIN_TRANS{,_BYVAL}, which skips the transition
     * function if the transition value has become NULL (because a previous
     * transition function returned NULL). This step also needs to do the work
     * described next:
     *
     * Otherwise we call EEOP_AGG_PLAIN_TRANS{,_BYVAL}, which does not have to
     * perform either of the above checks.
     *
     * Having steps with overlapping responsibilities is not nice, but
     * aggregations are very performance sensitive, making this worthwhile.
     *
     * For ordered aggregates:
     *
     * Only need to choose between the faster path for a single ordered
     * column, and the one between multiple columns. Checking strictness etc
     * is done when finalizing the aggregate. See
     * process_ordered_aggregate_{single, multi} and
     * advance_transition_function.
     */
    if !(*pertrans).aggsortrequired {
        if (*pertrans).transtypeByVal {
            if (*(*fcinfo).flinfo).fn_strict && (*pertrans).initValueIsNull {
                (*scratch).opcode = EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL as isize;
            } else if (*(*fcinfo).flinfo).fn_strict {
                (*scratch).opcode = EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL as isize;
            } else {
                (*scratch).opcode = EEOP_AGG_PLAIN_TRANS_BYVAL as isize;
            }
        } else {
            if (*(*fcinfo).flinfo).fn_strict && (*pertrans).initValueIsNull {
                (*scratch).opcode = EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYREF as isize;
            } else if (*(*fcinfo).flinfo).fn_strict {
                (*scratch).opcode = EEOP_AGG_PLAIN_TRANS_STRICT_BYREF as isize;
            } else {
                (*scratch).opcode = EEOP_AGG_PLAIN_TRANS_BYREF as isize;
            }
        }
    } else if (*pertrans).numInputs == 1 && (*pertrans).numSortCols == 1 {
        (*scratch).opcode = EEOP_AGG_ORDERED_TRANS_DATUM as isize;
    } else {
        (*scratch).opcode = EEOP_AGG_ORDERED_TRANS_TUPLE as isize;
    }

    (*scratch).d.agg_trans.pertrans = pertrans;
    (*scratch).d.agg_trans.setno = setno;
    (*scratch).d.agg_trans.setoff = setoff;
    (*scratch).d.agg_trans.transno = transno;
    (*scratch).d.agg_trans.aggcontext = aggcontext;
    ExprEvalPushStep(state, scratch);

    /* fix up jumpnull */
    if adjust_jumpnull != -1 {
        let as_: *mut ExprEvalStep = (*state).steps.offset(adjust_jumpnull as isize);

        Assert!((*as_).opcode == EEOP_AGG_PLAIN_PERGROUP_NULLCHECK as isize);
        Assert!((*as_).d.agg_plain_pergroup_nullcheck.jumpnull == -1);
        (*as_).d.agg_plain_pergroup_nullcheck.jumpnull = (*state).steps_len;
    }
}

/*
 * Build an ExprState that calls the given hash function(s) on the attnums
 * given by 'keyColIdx' .  When numCols > 1, the hash values returned by each
 * hash function are combined to produce a single hash value.
 *
 * desc: tuple descriptor for the to-be-hashed columns
 * ops: TupleTableSlotOps to use for the give TupleDesc
 * hashfunctions: FmgrInfos for each hash function to call, one per numCols.
 * These are used directly in the returned ExprState so must remain allocated.
 * collations: collation to use when calling the hash function.
 * numCols: array length of hashfunctions, collations and keyColIdx.
 * parent: PlanState node that the resulting ExprState will be evaluated at
 * init_value: Normally 0, but can be set to other values to seed the hash
 * with.  Non-zero is marginally slower, so best to only use if it's provably
 * worthwhile.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBuildHash32FromAttrs(
    desc: TupleDesc,
    ops: *const TupleTableSlotOps,
    hashfunctions: *mut FmgrInfo,
    collations: *mut Oid,
    numCols: c_int,
    keyColIdx: *mut AttrNumber,
    parent: *mut PlanState,
    init_value: uint32,
) -> *mut ExprState {
    let state: *mut ExprState = makeNode::<ExprState>(T_ExprState);
    let mut scratch: ExprEvalStep = core::mem::zeroed();
    let mut iresult: *mut NullableDatum = null_mut();
    let mut opcode: isize;
    let mut last_attnum: AttrNumber = 0;

    Assert!(numCols >= 0);

    (*state).parent = parent;

    /*
     * Make a place to store intermediate hash values between subsequent
     * hashing of individual columns.  We only need this if there is more than
     * one column to hash or an initial value plus one column.
     */
    if numCols as int64 + (init_value != 0) as int64 > 1 {
        iresult = palloc_object::<NullableDatum>();
    }

    /* find the highest attnum so we deform the tuple to that point */
    {
        let mut i: c_int = 0;
        while i < numCols {
            last_attnum = Max(last_attnum, *keyColIdx.offset(i as isize));
            i += 1;
        }
    }

    scratch.opcode = EEOP_INNER_FETCHSOME as isize;
    scratch.d.fetch.last_var = last_attnum as c_int;
    scratch.d.fetch.fixed = false;
    scratch.d.fetch.kind = ops;
    scratch.d.fetch.known_desc = desc;
    if ExecComputeSlotInfo(state, &raw mut scratch) {
        ExprEvalPushStep(state, &raw const scratch);
    }

    if init_value == 0 {
        /*
         * No initial value, so we can assign the result of the hash function
         * for the first attribute without having to concern ourselves with
         * combining the result with any initial value.
         */
        opcode = EEOP_HASHDATUM_FIRST as isize;
    } else {
        /*
         * Set up operation to set the initial value.  Normally we store this
         * in the intermediate hash value location, but if there are no
         * columns to hash, store it in the ExprState's result field.
         */
        scratch.opcode = EEOP_HASHDATUM_SET_INITVAL as isize;
        scratch.d.hashdatum_initvalue.init_value = UInt32GetDatum(init_value);
        scratch.resvalue = if numCols > 0 {
            &raw mut (*iresult).value
        } else {
            &raw mut (*state).resvalue
        };
        scratch.resnull = if numCols > 0 {
            &raw mut (*iresult).isnull
        } else {
            &raw mut (*state).resnull
        };

        ExprEvalPushStep(state, &raw const scratch);

        /*
         * When using an initial value use the NEXT32 ops as the FIRST ops
         * would overwrite the stored initial value.
         */
        opcode = EEOP_HASHDATUM_NEXT32 as isize;
    }

    {
        let mut i: c_int = 0;
        while i < numCols {
            let finfo: *mut FmgrInfo;
            let fcinfo: FunctionCallInfo;
            let inputcollid: Oid = *collations.offset(i as isize);
            let attnum: AttrNumber = (*keyColIdx.offset(i as isize) as c_int - 1) as AttrNumber;

            finfo = hashfunctions.offset(i as isize);
            fcinfo = palloc0(SizeForFunctionCallInfo(1)) as FunctionCallInfo;

            /* Initialize function call parameter structure too */
            InitFunctionCallInfoData(fcinfo, finfo, 1, inputcollid, null_mut(), null_mut());

            /*
             * Fetch inner Var for this attnum and store it in the 1st arg of the
             * hash func.
             */
            scratch.opcode = EEOP_INNER_VAR as isize;
            scratch.resvalue = &raw mut (*fcinfo_arg(fcinfo, 0)).value;
            scratch.resnull = &raw mut (*fcinfo_arg(fcinfo, 0)).isnull;
            scratch.d.var.attnum = attnum as c_int;
            scratch.d.var.vartype = (*TupleDescAttr(desc, attnum as c_int)).atttypid;
            scratch.d.var.varreturningtype = VAR_RETURNING_DEFAULT;

            ExprEvalPushStep(state, &raw const scratch);

            /* Call the hash function */
            scratch.opcode = opcode;

            if i == numCols - 1 {
                /*
                 * The result for hashing the final column is stored in the
                 * ExprState.
                 */
                scratch.resvalue = &raw mut (*state).resvalue;
                scratch.resnull = &raw mut (*state).resnull;
            } else {
                Assert!(!iresult.is_null());

                /* intermediate values are stored in an intermediate result */
                scratch.resvalue = &raw mut (*iresult).value;
                scratch.resnull = &raw mut (*iresult).isnull;
            }

            /*
             * NEXT32 opcodes need to look at the intermediate result.  We might
             * as well just set this for all ops.  FIRSTs won't look at it.
             */
            scratch.d.hashdatum.iresult = iresult;

            scratch.d.hashdatum.finfo = finfo;
            scratch.d.hashdatum.fcinfo_data = fcinfo;
            scratch.d.hashdatum.fn_addr = (*finfo).fn_addr;
            scratch.d.hashdatum.jumpdone = -1;

            ExprEvalPushStep(state, &raw const scratch);

            /* subsequent attnums must be combined with the previous */
            opcode = EEOP_HASHDATUM_NEXT32 as isize;
            i += 1;
        }
    }

    scratch.resvalue = null_mut();
    scratch.resnull = null_mut();
    scratch.opcode = EEOP_DONE_RETURN as isize;
    ExprEvalPushStep(state, &raw const scratch);

    ExecReadyExpr(state);

    return state;
}

/*
 * Build an ExprState that calls the given hash function(s) on the given
 * 'hash_exprs'.  When multiple expressions are present, the hash values
 * returned by each hash function are combined to produce a single hash value.
 *
 * If any hash_expr yields NULL and the corresponding hash operator is strict,
 * the created ExprState will return NULL.  (If the operator is not strict,
 * we treat NULL values as having a hash value of zero.  The hash functions
 * themselves are always treated as strict.)
 *
 * desc: tuple descriptor for the to-be-hashed expressions
 * ops: TupleTableSlotOps for the TupleDesc
 * hashfunc_oids: Oid for each hash function to call, one for each 'hash_expr'
 * collations: collation to use when calling the hash function
 * hash_exprs: list of expressions to hash the value of
 * opstrict: strictness flag for each hash function's comparison operator
 * parent: PlanState node that the 'hash_exprs' will be evaluated at
 * init_value: Normally 0, but can be set to other values to seed the hash
 * with some other value.  Using non-zero is slightly less efficient but can
 * be useful.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* desc and ops are unused in the C too */
pub unsafe extern "C" fn ExecBuildHash32Expr(
    desc: TupleDesc,
    ops: *const TupleTableSlotOps,
    hashfunc_oids: *const Oid,
    collations: *const List,
    hash_exprs: *const List,
    opstrict: *const bool,
    parent: *mut PlanState,
    init_value: uint32,
) -> *mut ExprState {
    let state: *mut ExprState = makeNode::<ExprState>(T_ExprState);
    let mut scratch: ExprEvalStep = core::mem::zeroed();
    let mut iresult: *mut NullableDatum = null_mut();
    let mut adjust_jumps: *mut List = NIL;
    let mut lc: *mut ListCell;
    let mut lc2: *mut ListCell;
    let mut strict_opcode: isize;
    let mut opcode: isize;
    let num_exprs: c_int = list_length(hash_exprs);

    Assert!(num_exprs == list_length(collations));

    (*state).parent = parent;

    /* Insert setup steps as needed. */
    ExecCreateExprSetupSteps(state, hash_exprs as *mut Node);

    /*
     * Make a place to store intermediate hash values between subsequent
     * hashing of individual expressions.  We only need this if there is more
     * than one expression to hash or an initial value plus one expression.
     */
    if num_exprs as int64 + (init_value != 0) as int64 > 1 {
        iresult = palloc_object::<NullableDatum>();
    }

    if init_value == 0 {
        /*
         * No initial value, so we can assign the result of the hash function
         * for the first hash_expr without having to concern ourselves with
         * combining the result with any initial value.
         */
        strict_opcode = EEOP_HASHDATUM_FIRST_STRICT as isize;
        opcode = EEOP_HASHDATUM_FIRST as isize;
    } else {
        /*
         * Set up operation to set the initial value.  Normally we store this
         * in the intermediate hash value location, but if there are no exprs
         * to hash, store it in the ExprState's result field.
         */
        scratch.opcode = EEOP_HASHDATUM_SET_INITVAL as isize;
        scratch.d.hashdatum_initvalue.init_value = UInt32GetDatum(init_value);
        scratch.resvalue = if num_exprs > 0 {
            &raw mut (*iresult).value
        } else {
            &raw mut (*state).resvalue
        };
        scratch.resnull = if num_exprs > 0 {
            &raw mut (*iresult).isnull
        } else {
            &raw mut (*state).resnull
        };

        ExprEvalPushStep(state, &raw const scratch);

        /*
         * When using an initial value use the NEXT32/NEXT32_STRICT ops as the
         * FIRST/FIRST_STRICT ops would overwrite the stored initial value.
         */
        strict_opcode = EEOP_HASHDATUM_NEXT32_STRICT as isize;
        opcode = EEOP_HASHDATUM_NEXT32 as isize;
    }

    forboth!(lc, hash_exprs, lc2, collations, lc__state, {
        let expr: *mut Expr = *lfirst(lc) as *mut Expr;
        let finfo: *mut FmgrInfo;
        let fcinfo: FunctionCallInfo;
        let i: c_int = foreach_current_index!(lc__state);
        let funcid: Oid;
        let inputcollid: Oid = lfirst_oid(lc2);

        funcid = *hashfunc_oids.offset(i as isize);

        /* Allocate hash function lookup data. */
        finfo = palloc0_object::<FmgrInfo>();
        fcinfo = palloc0(SizeForFunctionCallInfo(1)) as FunctionCallInfo;

        fmgr_info(funcid, finfo);

        /*
         * Build the steps to evaluate the hash function's argument, placing
         * the value in the 0th argument of the hash func.
         */
        ExecInitExprRec(
            expr,
            state,
            &raw mut (*fcinfo_arg(fcinfo, 0)).value,
            &raw mut (*fcinfo_arg(fcinfo, 0)).isnull,
        );

        if i == num_exprs - 1 {
            /* the result for hashing the final expr is stored in the state */
            scratch.resvalue = &raw mut (*state).resvalue;
            scratch.resnull = &raw mut (*state).resnull;
        } else {
            Assert!(!iresult.is_null());

            /* intermediate values are stored in an intermediate result */
            scratch.resvalue = &raw mut (*iresult).value;
            scratch.resnull = &raw mut (*iresult).isnull;
        }

        /*
         * NEXT32 opcodes need to look at the intermediate result.  We might
         * as well just set this for all ops.  FIRSTs won't look at it.
         */
        scratch.d.hashdatum.iresult = iresult;

        /* Initialize function call parameter structure too */
        InitFunctionCallInfoData(fcinfo, finfo, 1, inputcollid, null_mut(), null_mut());

        scratch.d.hashdatum.finfo = finfo;
        scratch.d.hashdatum.fcinfo_data = fcinfo;
        scratch.d.hashdatum.fn_addr = (*finfo).fn_addr;

        scratch.opcode = if *opstrict.offset(i as isize) {
            strict_opcode
        } else {
            opcode
        };
        scratch.d.hashdatum.jumpdone = -1;

        ExprEvalPushStep(state, &raw const scratch);
        adjust_jumps = lappend_int(adjust_jumps, (*state).steps_len - 1);

        /*
         * For subsequent keys we must combine the hash value with the
         * previous hashes.
         */
        strict_opcode = EEOP_HASHDATUM_NEXT32_STRICT as isize;
        opcode = EEOP_HASHDATUM_NEXT32 as isize;
    });

    /* adjust jump targets */
    foreach!(lc, adjust_jumps, {
        let as_: *mut ExprEvalStep = (*state).steps.offset(*lfirst_int(lc) as isize);

        Assert!(
            (*as_).opcode == EEOP_HASHDATUM_FIRST as isize
                || (*as_).opcode == EEOP_HASHDATUM_FIRST_STRICT as isize
                || (*as_).opcode == EEOP_HASHDATUM_NEXT32 as isize
                || (*as_).opcode == EEOP_HASHDATUM_NEXT32_STRICT as isize
        );
        Assert!((*as_).d.hashdatum.jumpdone == -1);
        (*as_).d.hashdatum.jumpdone = (*state).steps_len;
    });

    scratch.resvalue = null_mut();
    scratch.resnull = null_mut();
    scratch.opcode = EEOP_DONE_RETURN as isize;
    ExprEvalPushStep(state, &raw const scratch);

    ExecReadyExpr(state);

    return state;
}

/*
 * Build equality expression that can be evaluated using ExecQual(), returning
 * true if the expression context's inner/outer tuple are NOT DISTINCT. I.e
 * two nulls match, a null and a not-null don't match.
 *
 * desc: tuple descriptor of the to-be-compared tuples
 * numCols: the number of attributes to be examined
 * keyColIdx: array of attribute column numbers
 * eqFunctions: array of function oids of the equality functions to use
 * parent: parent executor node
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBuildGroupingEqual(
    ldesc: TupleDesc,
    rdesc: TupleDesc,
    lops: *const TupleTableSlotOps,
    rops: *const TupleTableSlotOps,
    numCols: c_int,
    keyColIdx: *const AttrNumber,
    eqfunctions: *const Oid,
    collations: *const Oid,
    parent: *mut PlanState,
) -> *mut ExprState {
    let state: *mut ExprState = makeNode::<ExprState>(T_ExprState);
    let mut scratch: ExprEvalStep = core::mem::zeroed();
    let mut maxatt: c_int = -1;
    let mut adjust_jumps: *mut List = NIL;
    let mut lc: *mut ListCell;

    /*
     * When no columns are actually compared, the result's always true. See
     * special case in ExecQual().
     */
    if numCols == 0 {
        return null_mut();
    }

    (*state).expr = null_mut();
    (*state).flags = EEO_FLAG_IS_QUAL as uint8;
    (*state).parent = parent;

    scratch.resvalue = &raw mut (*state).resvalue;
    scratch.resnull = &raw mut (*state).resnull;

    /* compute max needed attribute */
    {
        let mut natt: c_int = 0;
        while natt < numCols {
            let attno: c_int = *keyColIdx.offset(natt as isize) as c_int;

            if attno > maxatt {
                maxatt = attno;
            }
            natt += 1;
        }
    }
    Assert!(maxatt >= 0);

    /* push deform steps */
    scratch.opcode = EEOP_INNER_FETCHSOME as isize;
    scratch.d.fetch.last_var = maxatt;
    scratch.d.fetch.fixed = false;
    scratch.d.fetch.known_desc = ldesc;
    scratch.d.fetch.kind = lops;
    if ExecComputeSlotInfo(state, &raw mut scratch) {
        ExprEvalPushStep(state, &raw const scratch);
    }

    scratch.opcode = EEOP_OUTER_FETCHSOME as isize;
    scratch.d.fetch.last_var = maxatt;
    scratch.d.fetch.fixed = false;
    scratch.d.fetch.known_desc = rdesc;
    scratch.d.fetch.kind = rops;
    if ExecComputeSlotInfo(state, &raw mut scratch) {
        ExprEvalPushStep(state, &raw const scratch);
    }

    /*
     * Start comparing at the last field (least significant sort key). That's
     * the most likely to be different if we are dealing with sorted input.
     */
    {
        let mut natt: c_int = numCols;
        while {
            natt -= 1;
            natt >= 0
        } {
            let attno: c_int = *keyColIdx.offset(natt as isize) as c_int;
            let latt: Form_pg_attribute = TupleDescAttr(ldesc, attno - 1);
            let ratt: Form_pg_attribute = TupleDescAttr(rdesc, attno - 1);
            let foid: Oid = *eqfunctions.offset(natt as isize);
            let collid: Oid = *collations.offset(natt as isize);
            let finfo: *mut FmgrInfo;
            let fcinfo: FunctionCallInfo;
            let aclresult: AclResult;

            /* Check permission to call function */
            aclresult = object_aclcheck(
                ProcedureRelationId as Oid,
                foid,
                GetUserId(),
                ACL_EXECUTE as AclMode,
            );
            if aclresult != ACLCHECK_OK {
                aclcheck_error(aclresult, OBJECT_FUNCTION, get_func_name(foid));
            }

            InvokeFunctionExecuteHook(foid);

            /* Set up the primary fmgr lookup information */
            finfo = palloc0_object::<FmgrInfo>();
            fcinfo = palloc0(SizeForFunctionCallInfo(2)) as FunctionCallInfo;
            fmgr_info(foid, finfo);
            fmgr_info_set_expr(null_mut(), finfo);
            InitFunctionCallInfoData(fcinfo, finfo, 2, collid, null_mut(), null_mut());

            /* left arg */
            scratch.opcode = EEOP_INNER_VAR as isize;
            scratch.d.var.attnum = attno - 1;
            scratch.d.var.vartype = (*latt).atttypid;
            scratch.d.var.varreturningtype = VAR_RETURNING_DEFAULT;
            scratch.resvalue = &raw mut (*fcinfo_arg(fcinfo, 0)).value;
            scratch.resnull = &raw mut (*fcinfo_arg(fcinfo, 0)).isnull;
            ExprEvalPushStep(state, &raw const scratch);

            /* right arg */
            scratch.opcode = EEOP_OUTER_VAR as isize;
            scratch.d.var.attnum = attno - 1;
            scratch.d.var.vartype = (*ratt).atttypid;
            scratch.d.var.varreturningtype = VAR_RETURNING_DEFAULT;
            scratch.resvalue = &raw mut (*fcinfo_arg(fcinfo, 1)).value;
            scratch.resnull = &raw mut (*fcinfo_arg(fcinfo, 1)).isnull;
            ExprEvalPushStep(state, &raw const scratch);

            /* evaluate distinctness */
            scratch.opcode = EEOP_NOT_DISTINCT as isize;
            scratch.d.func.finfo = finfo;
            scratch.d.func.fcinfo_data = fcinfo;
            scratch.d.func.fn_addr = (*finfo).fn_addr;
            scratch.d.func.nargs = 2;
            scratch.resvalue = &raw mut (*state).resvalue;
            scratch.resnull = &raw mut (*state).resnull;
            ExprEvalPushStep(state, &raw const scratch);

            /* then emit EEOP_QUAL to detect if result is false (or null) */
            scratch.opcode = EEOP_QUAL as isize;
            scratch.d.qualexpr.jumpdone = -1;
            scratch.resvalue = &raw mut (*state).resvalue;
            scratch.resnull = &raw mut (*state).resnull;
            ExprEvalPushStep(state, &raw const scratch);
            adjust_jumps = lappend_int(adjust_jumps, (*state).steps_len - 1);
        }
    }

    /* adjust jump targets */
    foreach!(lc, adjust_jumps, {
        let as_: *mut ExprEvalStep = (*state).steps.offset(*lfirst_int(lc) as isize);

        Assert!((*as_).opcode == EEOP_QUAL as isize);
        Assert!((*as_).d.qualexpr.jumpdone == -1);
        (*as_).d.qualexpr.jumpdone = (*state).steps_len;
    });

    scratch.resvalue = null_mut();
    scratch.resnull = null_mut();
    scratch.opcode = EEOP_DONE_RETURN as isize;
    ExprEvalPushStep(state, &raw const scratch);

    ExecReadyExpr(state);

    return state;
}

/*
 * Build equality expression that can be evaluated using ExecQual(), returning
 * true if the expression context's inner/outer tuples are equal.  Datums in
 * the inner/outer slots are assumed to be in the same order and quantity as
 * the 'eqfunctions' parameter.  NULLs are treated as equal.
 *
 * desc: tuple descriptor of the to-be-compared tuples
 * lops: the slot ops for the inner tuple slots
 * rops: the slot ops for the outer tuple slots
 * eqFunctions: array of function oids of the equality functions to use
 * this must be the same length as the 'param_exprs' list.
 * collations: collation Oids to use for equality comparison. Must be the
 * same length as the 'param_exprs' list.
 * parent: parent executor node
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBuildParamSetEqual(
    desc: TupleDesc,
    lops: *const TupleTableSlotOps,
    rops: *const TupleTableSlotOps,
    eqfunctions: *const Oid,
    collations: *const Oid,
    param_exprs: *const List,
    parent: *mut PlanState,
) -> *mut ExprState {
    let state: *mut ExprState = makeNode::<ExprState>(T_ExprState);
    let mut scratch: ExprEvalStep = core::mem::zeroed();
    let maxatt: c_int = list_length(param_exprs);
    let mut adjust_jumps: *mut List = NIL;
    let mut lc: *mut ListCell;

    (*state).expr = null_mut();
    (*state).flags = EEO_FLAG_IS_QUAL as uint8;
    (*state).parent = parent;

    scratch.resvalue = &raw mut (*state).resvalue;
    scratch.resnull = &raw mut (*state).resnull;

    /* push deform steps */
    scratch.opcode = EEOP_INNER_FETCHSOME as isize;
    scratch.d.fetch.last_var = maxatt;
    scratch.d.fetch.fixed = false;
    scratch.d.fetch.known_desc = desc;
    scratch.d.fetch.kind = lops;
    if ExecComputeSlotInfo(state, &raw mut scratch) {
        ExprEvalPushStep(state, &raw const scratch);
    }

    scratch.opcode = EEOP_OUTER_FETCHSOME as isize;
    scratch.d.fetch.last_var = maxatt;
    scratch.d.fetch.fixed = false;
    scratch.d.fetch.known_desc = desc;
    scratch.d.fetch.kind = rops;
    if ExecComputeSlotInfo(state, &raw mut scratch) {
        ExprEvalPushStep(state, &raw const scratch);
    }

    {
        let mut attno: c_int = 0;
        while attno < maxatt {
            let att: Form_pg_attribute = TupleDescAttr(desc, attno);
            let foid: Oid = *eqfunctions.offset(attno as isize);
            let collid: Oid = *collations.offset(attno as isize);
            let finfo: *mut FmgrInfo;
            let fcinfo: FunctionCallInfo;
            let aclresult: AclResult;

            /* Check permission to call function */
            aclresult = object_aclcheck(
                ProcedureRelationId as Oid,
                foid,
                GetUserId(),
                ACL_EXECUTE as AclMode,
            );
            if aclresult != ACLCHECK_OK {
                aclcheck_error(aclresult, OBJECT_FUNCTION, get_func_name(foid));
            }

            InvokeFunctionExecuteHook(foid);

            /* Set up the primary fmgr lookup information */
            finfo = palloc0_object::<FmgrInfo>();
            fcinfo = palloc0(SizeForFunctionCallInfo(2)) as FunctionCallInfo;
            fmgr_info(foid, finfo);
            fmgr_info_set_expr(null_mut(), finfo);
            InitFunctionCallInfoData(fcinfo, finfo, 2, collid, null_mut(), null_mut());

            /* left arg */
            scratch.opcode = EEOP_INNER_VAR as isize;
            scratch.d.var.attnum = attno;
            scratch.d.var.vartype = (*att).atttypid;
            scratch.d.var.varreturningtype = VAR_RETURNING_DEFAULT;
            scratch.resvalue = &raw mut (*fcinfo_arg(fcinfo, 0)).value;
            scratch.resnull = &raw mut (*fcinfo_arg(fcinfo, 0)).isnull;
            ExprEvalPushStep(state, &raw const scratch);

            /* right arg */
            scratch.opcode = EEOP_OUTER_VAR as isize;
            scratch.d.var.attnum = attno;
            scratch.d.var.vartype = (*att).atttypid;
            scratch.d.var.varreturningtype = VAR_RETURNING_DEFAULT;
            scratch.resvalue = &raw mut (*fcinfo_arg(fcinfo, 1)).value;
            scratch.resnull = &raw mut (*fcinfo_arg(fcinfo, 1)).isnull;
            ExprEvalPushStep(state, &raw const scratch);

            /* evaluate distinctness */
            scratch.opcode = EEOP_NOT_DISTINCT as isize;
            scratch.d.func.finfo = finfo;
            scratch.d.func.fcinfo_data = fcinfo;
            scratch.d.func.fn_addr = (*finfo).fn_addr;
            scratch.d.func.nargs = 2;
            scratch.resvalue = &raw mut (*state).resvalue;
            scratch.resnull = &raw mut (*state).resnull;
            ExprEvalPushStep(state, &raw const scratch);

            /* then emit EEOP_QUAL to detect if result is false (or null) */
            scratch.opcode = EEOP_QUAL as isize;
            scratch.d.qualexpr.jumpdone = -1;
            scratch.resvalue = &raw mut (*state).resvalue;
            scratch.resnull = &raw mut (*state).resnull;
            ExprEvalPushStep(state, &raw const scratch);
            adjust_jumps = lappend_int(adjust_jumps, (*state).steps_len - 1);
            attno += 1;
        }
    }

    /* adjust jump targets */
    foreach!(lc, adjust_jumps, {
        let as_: *mut ExprEvalStep = (*state).steps.offset(*lfirst_int(lc) as isize);

        Assert!((*as_).opcode == EEOP_QUAL as isize);
        Assert!((*as_).d.qualexpr.jumpdone == -1);
        (*as_).d.qualexpr.jumpdone = (*state).steps_len;
    });

    scratch.resvalue = null_mut();
    scratch.resnull = null_mut();
    scratch.opcode = EEOP_DONE_RETURN as isize;
    ExprEvalPushStep(state, &raw const scratch);

    ExecReadyExpr(state);

    return state;
}

/*
 * Push steps to evaluate a JsonExpr and its various subsidiary expressions.
 */
unsafe fn ExecInitJsonExpr(
    jsexpr: *mut JsonExpr,
    state: *mut ExprState,
    resv: *mut Datum,
    resnull: *mut bool,
    scratch: *mut ExprEvalStep,
) {
    let jsestate: *mut JsonExprState = palloc0_object::<JsonExprState>();
    let mut argexprlc: *mut ListCell;
    let mut argnamelc: *mut ListCell;
    let mut jumps_return_null: *mut List = NIL;
    let mut jumps_to_end: *mut List = NIL;
    let mut lc: *mut ListCell;
    let escontext: *mut ErrorSaveContext;
    let returning_domain: bool =
        get_typtype((*(*jsexpr).returning).typid) == TYPTYPE_DOMAIN as c_char;

    Assert!(!(*jsexpr).on_error.is_null());

    (*jsestate).jsexpr = jsexpr;

    /*
     * Evaluate formatted_expr storing the result into
     * jsestate->formatted_expr.
     */
    ExecInitExprRec(
        (*jsexpr).formatted_expr as *mut Expr,
        state,
        &raw mut (*jsestate).formatted_expr.value,
        &raw mut (*jsestate).formatted_expr.isnull,
    );

    /* JUMP to return NULL if formatted_expr evaluates to NULL */
    jumps_return_null = lappend_int(jumps_return_null, (*state).steps_len);
    (*scratch).opcode = EEOP_JUMP_IF_NULL as isize;
    (*scratch).resnull = &raw mut (*jsestate).formatted_expr.isnull;
    (*scratch).d.jump.jumpdone = -1; /* set below */
    ExprEvalPushStep(state, scratch);

    /*
     * Evaluate pathspec expression storing the result into
     * jsestate->pathspec.
     */
    ExecInitExprRec(
        (*jsexpr).path_spec as *mut Expr,
        state,
        &raw mut (*jsestate).pathspec.value,
        &raw mut (*jsestate).pathspec.isnull,
    );

    /* JUMP to return NULL if path_spec evaluates to NULL */
    jumps_return_null = lappend_int(jumps_return_null, (*state).steps_len);
    (*scratch).opcode = EEOP_JUMP_IF_NULL as isize;
    (*scratch).resnull = &raw mut (*jsestate).pathspec.isnull;
    (*scratch).d.jump.jumpdone = -1; /* set below */
    ExprEvalPushStep(state, scratch);

    /* Steps to compute PASSING args. */
    (*jsestate).args = NIL;
    forboth!(
        argexprlc,
        (*jsexpr).passing_values,
        argnamelc,
        (*jsexpr).passing_names,
        {
            let argexpr: *mut Expr = *lfirst(argexprlc) as *mut Expr;
            let argname: *mut String = lfirst_node::<String>(T_String, argnamelc);
            let var: *mut JsonPathVariable = palloc_object::<JsonPathVariable>();

            (*var).name = (*argname).sval;
            (*var).namelen = strlen((*var).name) as c_int;
            (*var).typid = exprType(argexpr as *mut Node);
            (*var).typmod = exprTypmod(argexpr as *mut Node);

            ExecInitExprRec(
                argexpr,
                state,
                &raw mut (*var).value,
                &raw mut (*var).isnull,
            );

            (*jsestate).args = lappend((*jsestate).args, var as *mut c_void);
        }
    );

    /*
     * Adjust jump target addresses of JUMPs that we added above to point to
     * the EEOP_JSONEXPR_PATH step.  That step itself handles the case where
     * either formatted_expr or pathspec is NULL by returning NULL, which
     * ensures that JsonExprState's empty/error flags are reset for every row
     * before the ON EMPTY / ON ERROR steps below look at them.
     */
    foreach!(lc, jumps_return_null, {
        let as_: *mut ExprEvalStep = (*state).steps.offset(*lfirst_int(lc) as isize);

        (*as_).d.jump.jumpdone = (*state).steps_len;
    });

    /* Step for jsonpath evaluation; see ExecEvalJsonExprPath(). */
    (*scratch).opcode = EEOP_JSONEXPR_PATH as isize;
    (*scratch).resvalue = resv;
    (*scratch).resnull = resnull;
    (*scratch).d.jsonexpr.jsestate = jsestate;
    ExprEvalPushStep(state, scratch);

    escontext = if (*(*jsexpr).on_error).btype != JSON_BEHAVIOR_ERROR {
        &raw mut (*jsestate).escontext
    } else {
        null_mut()
    };

    /*
     * To handle coercion errors softly, use the following ErrorSaveContext to
     * pass to ExecInitExprRec() when initializing the coercion expressions
     * and in the EEOP_JSONEXPR_COERCION step.
     */
    (*jsestate).escontext.type_ = T_ErrorSaveContext;

    /*
     * Steps to coerce the result value computed by EEOP_JSONEXPR_PATH or the
     * NULL that it returns on NULL input.
     */
    (*jsestate).jump_eval_coercion = -1;
    if (*jsexpr).use_json_coercion {
        (*jsestate).jump_eval_coercion = (*state).steps_len;

        ExecInitJsonCoercion(
            state,
            (*jsexpr).returning,
            escontext,
            (*jsexpr).omit_quotes,
            (*jsexpr).op == JSON_EXISTS_OP,
            resv,
            resnull,
        );
    } else if (*jsexpr).use_io_coercion {
        /*
         * Here we only need to initialize the FunctionCallInfo for the target
         * type's input function, which is called by ExecEvalJsonExprPath()
         * itself, so no additional step is necessary.
         */
        let mut typinput: Oid = 0; /* uninitialized in the C */
        let mut typioparam: Oid = 0; /* uninitialized in the C */
        let finfo: *mut FmgrInfo;
        let fcinfo: FunctionCallInfo;

        getTypeInputInfo(
            (*(*jsexpr).returning).typid,
            &raw mut typinput,
            &raw mut typioparam,
        );
        finfo = palloc0_object::<FmgrInfo>();
        fcinfo = palloc0(SizeForFunctionCallInfo(3)) as FunctionCallInfo;
        fmgr_info(typinput, finfo);
        fmgr_info_set_expr((*jsexpr).returning as *mut Node, finfo);
        InitFunctionCallInfoData(fcinfo, finfo, 3, InvalidOid, null_mut(), null_mut());

        /*
         * We can preload the second and third arguments for the input
         * function, since they're constants.
         */
        (*fcinfo_arg(fcinfo, 1)).value = ObjectIdGetDatum(typioparam);
        (*fcinfo_arg(fcinfo, 1)).isnull = false;
        (*fcinfo_arg(fcinfo, 2)).value = Int32GetDatum((*(*jsexpr).returning).typmod);
        (*fcinfo_arg(fcinfo, 2)).isnull = false;
        (*fcinfo).context = escontext as *mut Node;

        (*jsestate).input_fcinfo = fcinfo;
    }

    /*
     * Add a special step, if needed, to check if the coercion evaluation ran
     * into an error but was not thrown because the ON ERROR behavior is not
     * ERROR.  It will set jsestate->error if an error did occur.
     */
    if (*jsestate).jump_eval_coercion >= 0 && !escontext.is_null() {
        (*scratch).opcode = EEOP_JSONEXPR_COERCION_FINISH as isize;
        (*scratch).d.jsonexpr.jsestate = jsestate;
        ExprEvalPushStep(state, scratch);
    }

    /* jsestate->jump_empty = jsestate->jump_error = -1; */
    (*jsestate).jump_error = -1;
    (*jsestate).jump_empty = (*jsestate).jump_error;

    /*
     * Step to check jsestate->error and return the ON ERROR expression if
     * there is one.  This handles both the errors that occur during jsonpath
     * evaluation in EEOP_JSONEXPR_PATH and subsequent coercion evaluation.
     *
     * Speed up common cases by avoiding extra steps for a NULL-valued ON
     * ERROR expression unless RETURNING a domain type, where constraints must
     * be checked. ExecEvalJsonExprPath() already returns NULL on error,
     * making additional steps unnecessary in typical scenarios. Note that the
     * default ON ERROR behavior for JSON_VALUE() and JSON_QUERY() is to
     * return NULL.
     */
    if (*(*jsexpr).on_error).btype != JSON_BEHAVIOR_ERROR
        && (!(IsA((*(*jsexpr).on_error).expr, T_Const)
            && (*((*(*jsexpr).on_error).expr as *mut Const)).constisnull)
            || returning_domain)
    {
        let saved_escontext: *mut ErrorSaveContext;

        (*jsestate).jump_error = (*state).steps_len;

        /* JUMP to end if false, that is, skip the ON ERROR expression. */
        jumps_to_end = lappend_int(jumps_to_end, (*state).steps_len);
        (*scratch).opcode = EEOP_JUMP_IF_NOT_TRUE as isize;
        (*scratch).resvalue = &raw mut (*jsestate).error.value;
        (*scratch).resnull = &raw mut (*jsestate).error.isnull;
        (*scratch).d.jump.jumpdone = -1; /* set below */
        ExprEvalPushStep(state, scratch);

        /*
         * Steps to evaluate the ON ERROR expression; handle errors softly to
         * rethrow them in COERCION_FINISH step that will be added later.
         */
        saved_escontext = (*state).escontext;
        (*state).escontext = escontext;
        ExecInitExprRec(
            (*(*jsexpr).on_error).expr as *mut Expr,
            state,
            resv,
            resnull,
        );
        (*state).escontext = saved_escontext;

        /* Step to coerce the ON ERROR expression if needed */
        if (*(*jsexpr).on_error).coerce {
            ExecInitJsonCoercion(
                state,
                (*jsexpr).returning,
                escontext,
                (*jsexpr).omit_quotes,
                false,
                resv,
                resnull,
            );
        }

        /*
         * Add a COERCION_FINISH step to throw any error saved while
         * evaluating the ON ERROR expression or coercing its result.
         */
        (*scratch).opcode = EEOP_JSONEXPR_COERCION_FINISH as isize;
        (*scratch).resvalue = resv;
        (*scratch).resnull = resnull;
        (*scratch).d.jsonexpr.jsestate = jsestate;
        ExprEvalPushStep(state, scratch);

        /* JUMP to end to skip the ON EMPTY steps added below. */
        jumps_to_end = lappend_int(jumps_to_end, (*state).steps_len);
        (*scratch).opcode = EEOP_JUMP as isize;
        (*scratch).d.jump.jumpdone = -1;
        ExprEvalPushStep(state, scratch);
    }

    /*
     * Step to check jsestate->empty and return the ON EMPTY expression if
     * there is one.
     *
     * See the comment above for details on the optimization for NULL-valued
     * expressions.
     */
    if !(*jsexpr).on_empty.is_null()
        && (*(*jsexpr).on_empty).btype != JSON_BEHAVIOR_ERROR
        && (!(IsA((*(*jsexpr).on_empty).expr, T_Const)
            && (*((*(*jsexpr).on_empty).expr as *mut Const)).constisnull)
            || returning_domain)
    {
        let saved_escontext: *mut ErrorSaveContext;

        (*jsestate).jump_empty = (*state).steps_len;

        /* JUMP to end if false, that is, skip the ON EMPTY expression. */
        jumps_to_end = lappend_int(jumps_to_end, (*state).steps_len);
        (*scratch).opcode = EEOP_JUMP_IF_NOT_TRUE as isize;
        (*scratch).resvalue = &raw mut (*jsestate).empty.value;
        (*scratch).resnull = &raw mut (*jsestate).empty.isnull;
        (*scratch).d.jump.jumpdone = -1; /* set below */
        ExprEvalPushStep(state, scratch);

        /*
         * Steps to evaluate the ON EMPTY expression.  Unless ON ERROR is
         * ERROR, errors are handled softly, to be rethrown by the
         * COERCION_FINISH step added below; otherwise they are thrown
         * directly.
         */
        saved_escontext = (*state).escontext;
        (*state).escontext = escontext;
        ExecInitExprRec(
            (*(*jsexpr).on_empty).expr as *mut Expr,
            state,
            resv,
            resnull,
        );
        (*state).escontext = saved_escontext;

        /* Step to coerce the ON EMPTY expression if needed */
        if (*(*jsexpr).on_empty).coerce {
            ExecInitJsonCoercion(
                state,
                (*jsexpr).returning,
                escontext,
                (*jsexpr).omit_quotes,
                false,
                resv,
                resnull,
            );
        }

        /*
         * If the ON EMPTY expression was evaluated softly, add a
         * COERCION_FINISH step to throw any error saved while evaluating it
         * or coercing its result.
         */
        if !escontext.is_null() {
            (*scratch).opcode = EEOP_JSONEXPR_COERCION_FINISH as isize;
            (*scratch).resvalue = resv;
            (*scratch).resnull = resnull;
            (*scratch).d.jsonexpr.jsestate = jsestate;
            ExprEvalPushStep(state, scratch);
        }
    }

    foreach!(lc, jumps_to_end, {
        let as_: *mut ExprEvalStep = (*state).steps.offset(*lfirst_int(lc) as isize);

        (*as_).d.jump.jumpdone = (*state).steps_len;
    });

    (*jsestate).jump_end = (*state).steps_len;
}

/*
 * Initialize a EEOP_JSONEXPR_COERCION step to coerce the value given in resv
 * to the given RETURNING type.
 */
unsafe fn ExecInitJsonCoercion(
    state: *mut ExprState,
    returning: *mut JsonReturning,
    escontext: *mut ErrorSaveContext,
    omit_quotes: bool,
    exists_coerce: bool,
    resv: *mut Datum,
    resnull: *mut bool,
) {
    let mut scratch: ExprEvalStep = core::mem::zeroed();

    /* For json_populate_type() */
    scratch.opcode = EEOP_JSONEXPR_COERCION as isize;
    scratch.resvalue = resv;
    scratch.resnull = resnull;
    scratch.d.jsonexpr_coercion.targettype = (*returning).typid;
    scratch.d.jsonexpr_coercion.targettypmod = (*returning).typmod;
    scratch.d.jsonexpr_coercion.json_coercion_cache = null_mut();
    scratch.d.jsonexpr_coercion.escontext = escontext;
    scratch.d.jsonexpr_coercion.omit_quotes = omit_quotes;
    scratch.d.jsonexpr_coercion.exists_coerce = exists_coerce;
    scratch.d.jsonexpr_coercion.exists_cast_to_int =
        exists_coerce && getBaseType((*returning).typid) == INT4OID as Oid;
    scratch.d.jsonexpr_coercion.exists_check_domain =
        exists_coerce && DomainHasConstraints((*returning).typid, null_mut());
    ExprEvalPushStep(state, &raw const scratch);
}
