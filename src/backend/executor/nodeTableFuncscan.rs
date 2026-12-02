/*-------------------------------------------------------------------------
 *
 * nodeTableFuncscan.rs
 *	  Support routines for scanning RangeTableFunc (XMLTABLE like functions).
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeTableFuncscan.rs
 *
 * Ported from nodeTableFuncscan.c.
 *
 *-------------------------------------------------------------------------
 */
/*
 * INTERFACE ROUTINES
 *		ExecTableFuncScan		scans a function.
 *		ExecFunctionNext		retrieve next tuple in sequential order.
 *		ExecInitTableFuncScan	creates and initializes a TableFuncscan node.
 *		ExecEndTableFuncScan		releases any storage allocated.
 *		ExecReScanTableFuncScan rescans the function
 */

use core::ffi::{c_char, c_int};
use core::mem::transmute;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ExecInitTableFuncScan(_, _, _));
pg_check_decl!(ExecEndTableFuncScan(_));
pg_check_decl!(ExecReScanTableFuncScan(_));

/* (ExecScanAccessMtd) TableFuncNext */
#[inline(always)]
unsafe fn TableFuncNext_mtd() -> ExecScanAccessMtd {
    Some(transmute::<
        unsafe extern "C" fn(*mut TableFuncScanState) -> *mut TupleTableSlot,
        unsafe extern "C" fn(*mut ScanState) -> *mut TupleTableSlot,
    >(TableFuncNext))
}

/* (ExecScanRecheckMtd) TableFuncRecheck */
#[inline(always)]
unsafe fn TableFuncRecheck_mtd() -> ExecScanRecheckMtd {
    Some(transmute::<
        unsafe extern "C" fn(*mut TableFuncScanState, *mut TupleTableSlot) -> bool,
        unsafe extern "C" fn(*mut ScanState, *mut TupleTableSlot) -> bool,
    >(TableFuncRecheck))
}

/* ----------------------------------------------------------------
 *						Scan Support
 * ----------------------------------------------------------------
 */
/* ----------------------------------------------------------------
 *		TableFuncNext
 *
 *		This is a workhorse for ExecTableFuncScan
 * ----------------------------------------------------------------
 */
/* the C ABI because its address is passed as an ExecScanAccessMtd */
unsafe extern "C" fn TableFuncNext(node: *mut TableFuncScanState) -> *mut TupleTableSlot {
    let scanslot: *mut TupleTableSlot;

    scanslot = (*node).ss.ss_ScanTupleSlot;

    /*
     * If first time through, read all tuples from function and put them in a
     * tuplestore. Subsequent calls just fetch tuples from tuplestore.
     */
    if (*node).tupstore.is_null() {
        tfuncFetchRows(node, (*node).ss.ps.ps_ExprContext);
    }

    /*
     * Get the next tuple from tuplestore.
     */
    let _ = tuplestore_gettupleslot((*node).tupstore, true, false, scanslot);
    scanslot
}

/*
 * TableFuncRecheck -- access method routine to recheck a tuple in EvalPlanQual
 */
/* the C ABI because its address is passed as an ExecScanRecheckMtd */
#[allow(unused_variables)]
unsafe extern "C" fn TableFuncRecheck(
    node: *mut TableFuncScanState,
    slot: *mut TupleTableSlot,
) -> bool {
    /* nothing to check */
    true
}

/* ----------------------------------------------------------------
 *		ExecTableFuncScan(node)
 *
 *		Scans the function sequentially and returns the next qualifying
 *		tuple.
 *		We call the ExecScan() routine and pass it the appropriate
 *		access method functions.
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn ExecTableFuncScan(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut TableFuncScanState =
        castNode::<TableFuncScanState, _>(T_TableFuncScanState, pstate);

    ExecScan(
        &raw mut (*node).ss,
        TableFuncNext_mtd(),
        TableFuncRecheck_mtd(),
    )
}

/* ----------------------------------------------------------------
 *		ExecInitTableFuncScan
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitTableFuncScan(
    node: *mut TableFuncScan,
    estate: *mut EState,
    eflags: c_int,
) -> *mut TableFuncScanState {
    let scanstate: *mut TableFuncScanState;
    let tf: *mut TableFunc = (*node).tablefunc;
    let tupdesc: TupleDesc;
    let mut i: c_int;

    /* check for unsupported flags */
    Assert!((eflags & EXEC_FLAG_MARK) == 0);

    /*
     * TableFuncscan should not have any children.
     */
    Assert!(outerPlan(node).is_null());
    Assert!(innerPlan(node).is_null());

    /*
     * create new ScanState for node
     */
    scanstate = makeNode::<TableFuncScanState>(T_TableFuncScanState);
    (*scanstate).ss.ps.plan = node as *mut Plan;
    (*scanstate).ss.ps.state = estate;
    (*scanstate).ss.ps.ExecProcNode = Some(ExecTableFuncScan);

    /*
     * Miscellaneous initialization
     *
     * create expression context for node
     */
    ExecAssignExprContext(estate, &raw mut (*scanstate).ss.ps);

    /*
     * initialize source tuple type
     */
    tupdesc = BuildDescFromLists(
        (*tf).colnames,
        (*tf).coltypes,
        (*tf).coltypmods,
        (*tf).colcollations,
    );
    /* and the corresponding scan slot */
    ExecInitScanTupleSlot(
        estate,
        &raw mut (*scanstate).ss,
        tupdesc,
        &raw const TTSOpsMinimalTuple,
        0,
    );

    /*
     * Initialize result type and projection.
     */
    ExecInitResultTypeTL(&raw mut (*scanstate).ss.ps);
    ExecAssignScanProjectionInfo(&raw mut (*scanstate).ss);

    /*
     * initialize child expressions
     */
    (*scanstate).ss.ps.qual = ExecInitQual((*node).scan.plan.qual, &raw mut (*scanstate).ss.ps);

    /* Only XMLTABLE and JSON_TABLE are supported currently */
    (*scanstate).routine = if (*tf).functype == TFT_XMLTABLE {
        &raw const XmlTableRoutine
    } else {
        &raw const JsonbTableRoutine
    };

    (*scanstate).perTableCxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"TableFunc per value context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    (*scanstate).opaque = null_mut(); /* initialized at runtime */

    (*scanstate).ns_names = (*tf).ns_names;

    (*scanstate).ns_uris = ExecInitExprList((*tf).ns_uris, scanstate as *mut PlanState);
    (*scanstate).docexpr = ExecInitExpr((*tf).docexpr as *mut Expr, scanstate as *mut PlanState);
    (*scanstate).rowexpr = ExecInitExpr((*tf).rowexpr as *mut Expr, scanstate as *mut PlanState);
    (*scanstate).colexprs = ExecInitExprList((*tf).colexprs, scanstate as *mut PlanState);
    (*scanstate).coldefexprs = ExecInitExprList((*tf).coldefexprs, scanstate as *mut PlanState);
    (*scanstate).colvalexprs = ExecInitExprList((*tf).colvalexprs, scanstate as *mut PlanState);
    (*scanstate).passingvalexprs =
        ExecInitExprList((*tf).passingvalexprs, scanstate as *mut PlanState);

    (*scanstate).notnulls = (*tf).notnulls;

    /* these are allocated now and initialized later */
    (*scanstate).in_functions = palloc_array::<FmgrInfo>((*tupdesc).natts as Size);
    (*scanstate).typioparams = palloc_array::<Oid>((*tupdesc).natts as Size);

    /*
     * Fill in the necessary fmgr infos.
     */
    i = 0;
    while i < (*tupdesc).natts {
        /* uninitialized in the C; getTypeInputInfo always sets it */
        let mut in_funcid: Oid = InvalidOid;

        getTypeInputInfo(
            (*TupleDescAttr(tupdesc, i)).atttypid,
            &raw mut in_funcid,
            (*scanstate).typioparams.offset(i as isize),
        );
        fmgr_info(in_funcid, (*scanstate).in_functions.offset(i as isize));
        i += 1;
    }

    scanstate
}

/* ----------------------------------------------------------------
 *		ExecEndTableFuncScan
 *
 *		frees any storage allocated through C routines.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndTableFuncScan(node: *mut TableFuncScanState) {
    /*
     * Release tuplestore resources
     */
    if !(*node).tupstore.is_null() {
        tuplestore_end((*node).tupstore);
    }
    (*node).tupstore = null_mut();
}

/* ----------------------------------------------------------------
 *		ExecReScanTableFuncScan
 *
 *		Rescans the relation.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanTableFuncScan(node: *mut TableFuncScanState) {
    let chgparam: *mut Bitmapset = (*node).ss.ps.chgParam;

    if !(*node).ss.ps.ps_ResultTupleSlot.is_null() {
        ExecClearTuple((*node).ss.ps.ps_ResultTupleSlot);
    }
    ExecScanReScan(&raw mut (*node).ss);

    /*
     * Recompute when parameters are changed.
     */
    if !chgparam.is_null() {
        if !(*node).tupstore.is_null() {
            tuplestore_end((*node).tupstore);
            (*node).tupstore = null_mut();
        }
    }

    if !(*node).tupstore.is_null() {
        tuplestore_rescan((*node).tupstore);
    }
}

/* ----------------------------------------------------------------
 *		tfuncFetchRows
 *
 *		Read rows from a TableFunc producer
 * ----------------------------------------------------------------
 */
unsafe fn tfuncFetchRows(tstate: *mut TableFuncScanState, econtext: *mut ExprContext) {
    pg_func!(tfuncFetchRows);
    let routine: *const TableFuncRoutine = (*tstate).routine;
    let oldcxt: MemoryContext;
    /*
     * value and isnull have no initializer in the C; the TRY block's body
     * writes them, so they get one here (RULES.md section 7).
     */
    let mut value: Datum = 0;
    let mut isnull: bool = false;

    Assert!((*tstate).opaque.is_null());

    /* build tuplestore for the result */
    oldcxt = MemoryContextSwitchTo((*econtext).ecxt_per_query_memory);
    (*tstate).tupstore = tuplestore_begin_heap(false, false, work_mem);

    /*
     * Each call to fetch a new set of rows - of which there may be very many
     * if XMLTABLE or JSON_TABLE is being used in a lateral join - will
     * allocate a possibly substantial amount of memory, so we cannot use the
     * per-query context here. perTableCxt now serves the same function as
     * "argcontext" does in FunctionScan - a place to store per-one-call (i.e.
     * one result table) lifetime data (as opposed to per-query or
     * per-result-tuple).
     */
    MemoryContextSwitchTo((*tstate).perTableCxt);

    let mut pg_try = PG_TRY(|| {
        (*routine).InitOpaque.unwrap_unchecked()(
            tstate,
            (*(*(*tstate).ss.ss_ScanTupleSlot).tts_tupleDescriptor).natts,
        );

        /*
         * If evaluating the document expression returns NULL, the table
         * expression is empty and we return immediately.
         */
        value = ExecEvalExpr((*tstate).docexpr, econtext, &raw mut isnull);

        if !isnull {
            /* otherwise, pass the document value to the table builder */
            tfuncInitialize(tstate, econtext, value);

            /* initialize ordinality counter */
            (*tstate).ordinal = 1;

            /* Load all rows into the tuplestore, and we're done */
            tfuncLoadRows(tstate, econtext);
        }
    });
    if PG_CATCH(&mut pg_try) {
        if !(*tstate).opaque.is_null() {
            (*routine).DestroyOpaque.unwrap_unchecked()(tstate);
        }
        PG_RE_THROW();
    }
    PG_END_TRY(pg_try);

    /* clean up and return to original memory context */

    if !(*tstate).opaque.is_null() {
        (*routine).DestroyOpaque.unwrap_unchecked()(tstate);
        (*tstate).opaque = null_mut();
    }

    MemoryContextSwitchTo(oldcxt);
    MemoryContextReset((*tstate).perTableCxt);
}

/*
 * Fill in namespace declarations, the row filter, and column filters in a
 * table expression builder context.
 */
unsafe fn tfuncInitialize(tstate: *mut TableFuncScanState, econtext: *mut ExprContext, doc: Datum) {
    pg_func!(tfuncInitialize);
    let routine: *const TableFuncRoutine = (*tstate).routine;
    let tupdesc: TupleDesc;
    let mut lc1: *mut ListCell;
    let mut lc2: *mut ListCell;
    /* uninitialized in the C; ExecEvalExpr sets it before every read */
    let mut isnull: bool = false;
    let mut colno: c_int;
    let mut value: Datum;
    let ordinalitycol: c_int =
        (*(*((*tstate).ss.ps.plan as *mut TableFuncScan)).tablefunc).ordinalitycol;

    /*
     * Install the document as a possibly-toasted Datum into the tablefunc
     * context.
     */
    (*routine).SetDocument.unwrap_unchecked()(tstate, doc);

    /* Evaluate namespace specifications */
    forboth!(lc1, (*tstate).ns_uris, lc2, (*tstate).ns_names, {
        let expr: *mut ExprState = *lfirst(lc1) as *mut ExprState;
        let ns_node: *mut String = lfirst_node::<String>(T_String, lc2);
        let ns_uri: *mut c_char;
        let ns_name: *mut c_char;

        value = ExecEvalExpr(expr, econtext, &raw mut isnull);
        if isnull {
            ereport!(
                ERROR,
                errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                errmsg!("namespace URI must not be null")
            );
        }
        ns_uri = TextDatumGetCString(value);

        /* DEFAULT is passed down to SetNamespace as NULL */
        ns_name = if !ns_node.is_null() {
            strVal(ns_node)
        } else {
            null_mut()
        };

        (*routine).SetNamespace.unwrap_unchecked()(tstate, ns_name, ns_uri);
    });

    /*
     * Install the row filter expression, if any, into the table builder
     * context.
     */
    if (*routine).SetRowFilter.is_some() {
        value = ExecEvalExpr((*tstate).rowexpr, econtext, &raw mut isnull);
        if isnull {
            ereport!(
                ERROR,
                errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                errmsg!("row filter expression must not be null")
            );
        }

        (*routine).SetRowFilter.unwrap_unchecked()(tstate, TextDatumGetCString(value));
    }

    /*
     * Install the column filter expressions into the table builder context.
     * If an expression is given, use that; otherwise the column name itself
     * is the column filter.
     */
    colno = 0;
    tupdesc = (*(*tstate).ss.ss_ScanTupleSlot).tts_tupleDescriptor;
    foreach!(lc1, (*tstate).colexprs, {
        let colfilter: *mut c_char;
        let att: Form_pg_attribute = TupleDescAttr(tupdesc, colno);

        if colno != ordinalitycol {
            let colexpr: *mut ExprState = *lfirst(lc1) as *mut ExprState;

            if !colexpr.is_null() {
                value = ExecEvalExpr(colexpr, econtext, &raw mut isnull);
                if isnull {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                        errmsg!("column filter expression must not be null"),
                        errdetail!(
                            "Filter for column \"%s\" is null.",
                            NameStr(&raw const (*att).attname)
                        )
                    );
                }
                colfilter = TextDatumGetCString(value);
            } else {
                colfilter = NameStr(&raw const (*att).attname);
            }

            (*routine).SetColumnFilter.unwrap_unchecked()(tstate, colfilter, colno);
        }

        colno += 1;
    });
}

/*
 * Load all the rows from the TableFunc table builder into a tuplestore.
 */
unsafe fn tfuncLoadRows(tstate: *mut TableFuncScanState, econtext: *mut ExprContext) {
    pg_func!(tfuncLoadRows);
    let routine: *const TableFuncRoutine = (*tstate).routine;
    let slot: *mut TupleTableSlot = (*tstate).ss.ss_ScanTupleSlot;
    let tupdesc: TupleDesc = (*slot).tts_tupleDescriptor;
    let values: *mut Datum = (*slot).tts_values;
    let nulls: *mut bool = (*slot).tts_isnull;
    let natts: c_int = (*tupdesc).natts;
    let oldcxt: MemoryContext;
    let ordinalitycol: c_int;

    ordinalitycol = (*(*((*tstate).ss.ps.plan as *mut TableFuncScan)).tablefunc).ordinalitycol;

    /*
     * We need a short-lived memory context that we can clean up each time
     * around the loop, to avoid wasting space. Our default per-tuple context
     * is fine for the job, since we won't have used it for anything yet in
     * this tuple cycle.
     */
    oldcxt = MemoryContextSwitchTo((*econtext).ecxt_per_tuple_memory);

    /*
     * Keep requesting rows from the table builder until there aren't any.
     */
    while (*routine).FetchRow.unwrap_unchecked()(tstate) {
        let mut cell: *mut ListCell = list_head((*tstate).coldefexprs);
        let mut colno: c_int;

        CHECK_FOR_INTERRUPTS();

        ExecClearTuple((*tstate).ss.ss_ScanTupleSlot);

        /*
         * Obtain the value of each column for this row, installing them into
         * the slot; then add the tuple to the tuplestore.
         */
        colno = 0;
        while colno < natts {
            let att: Form_pg_attribute = TupleDescAttr(tupdesc, colno);

            if colno == ordinalitycol {
                /* Fast path for ordinality column */
                /* Int32GetDatum(tstate->ordinal++): the int64 is converted to int32 */
                *values.offset(colno as isize) = Int32GetDatum((*tstate).ordinal as int32);
                (*tstate).ordinal = (*tstate).ordinal.wrapping_add(1);
                *nulls.offset(colno as isize) = false;
            } else {
                /* uninitialized in the C; GetValue always sets it */
                let mut isnull: bool = false;

                *values.offset(colno as isize) = (*routine).GetValue.unwrap_unchecked()(
                    tstate,
                    colno,
                    (*att).atttypid,
                    (*att).atttypmod,
                    &raw mut isnull,
                );

                /* No value?  Evaluate and apply the default, if any */
                if isnull && !cell.is_null() {
                    let coldefexpr: *mut ExprState = *lfirst(cell) as *mut ExprState;

                    if !coldefexpr.is_null() {
                        *values.offset(colno as isize) =
                            ExecEvalExpr(coldefexpr, econtext, &raw mut isnull);
                    }
                }

                /* Verify a possible NOT NULL constraint */
                if isnull && bms_is_member(colno, (*tstate).notnulls) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                        errmsg!(
                            "null is not allowed in column \"%s\"",
                            NameStr(&raw const (*att).attname)
                        )
                    );
                }

                *nulls.offset(colno as isize) = isnull;
            }

            /* advance list of default expressions */
            if !cell.is_null() {
                cell = lnext((*tstate).coldefexprs, cell);
            }
            colno += 1;
        }

        tuplestore_putvalues((*tstate).tupstore, tupdesc, values, nulls);

        MemoryContextReset((*econtext).ecxt_per_tuple_memory);
    }

    MemoryContextSwitchTo(oldcxt);
}
