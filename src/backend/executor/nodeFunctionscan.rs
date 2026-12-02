/*-------------------------------------------------------------------------
 *
 * nodeFunctionscan.rs
 *	  Support routines for scanning RangeFunctions (functions in rangetable).
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeFunctionscan.rs
 *
 * Ported from nodeFunctionscan.c.
 *
 *-------------------------------------------------------------------------
 */
/*
 * INTERFACE ROUTINES
 *		ExecFunctionScan		scans a function.
 *		ExecFunctionNext		retrieve next tuple in sequential order.
 *		ExecInitFunctionScan	creates and initializes a functionscan node.
 *		ExecEndFunctionScan		releases any storage allocated.
 *		ExecReScanFunctionScan	rescans the function
 */

use core::ffi::c_int;
use core::mem::{offset_of, size_of, transmute};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ExecInitFunctionScan(_, _, _));
pg_check_decl!(ExecEndFunctionScan(_));
pg_check_decl!(ExecReScanFunctionScan(_));

/*
 * Runtime data for each function being scanned.
 *
 * execnodes.h only declares the struct; this definition shadows the
 * bindings' opaque type in this file.
 */
#[repr(C)]
struct FunctionScanPerFuncState {
    setexpr: *mut SetExprState,   /* state of the expression being evaluated */
    tupdesc: TupleDesc,           /* desc of the function result type */
    colcount: c_int,              /* expected number of result columns */
    tstore: *mut Tuplestorestate, /* holds the function result set */
    rowcount: int64,              /* # of rows in result set, -1 if not known */
    func_slot: *mut TupleTableSlot, /* function result slot (or NULL) */
}

/* The layout of the C's struct, from a C program built against the headers. */
const _: () = {
    assert!(size_of::<FunctionScanPerFuncState>() == 48);
    assert!(offset_of!(FunctionScanPerFuncState, setexpr) == 0);
    assert!(offset_of!(FunctionScanPerFuncState, tupdesc) == 8);
    assert!(offset_of!(FunctionScanPerFuncState, colcount) == 16);
    assert!(offset_of!(FunctionScanPerFuncState, tstore) == 24);
    assert!(offset_of!(FunctionScanPerFuncState, rowcount) == 32);
    assert!(offset_of!(FunctionScanPerFuncState, func_slot) == 40);
};

/* &node->funcstates[i], through the pointer the bindings give an opaque type */
#[inline(always)]
unsafe fn funcstates(node: *mut FunctionScanState, i: c_int) -> *mut FunctionScanPerFuncState {
    ((*node).funcstates as *mut FunctionScanPerFuncState).offset(i as isize)
}

/* (ExecScanAccessMtd) FunctionNext */
#[inline(always)]
unsafe fn FunctionNext_mtd() -> ExecScanAccessMtd {
    Some(transmute::<
        unsafe extern "C" fn(*mut FunctionScanState) -> *mut TupleTableSlot,
        unsafe extern "C" fn(*mut ScanState) -> *mut TupleTableSlot,
    >(FunctionNext))
}

/* (ExecScanRecheckMtd) FunctionRecheck */
#[inline(always)]
unsafe fn FunctionRecheck_mtd() -> ExecScanRecheckMtd {
    Some(transmute::<
        unsafe extern "C" fn(*mut FunctionScanState, *mut TupleTableSlot) -> bool,
        unsafe extern "C" fn(*mut ScanState, *mut TupleTableSlot) -> bool,
    >(FunctionRecheck))
}

/* ----------------------------------------------------------------
 *						Scan Support
 * ----------------------------------------------------------------
 */
/* ----------------------------------------------------------------
 *		FunctionNext
 *
 *		This is a workhorse for ExecFunctionScan
 * ----------------------------------------------------------------
 */
/* the C ABI because its address is passed as an ExecScanAccessMtd */
unsafe extern "C" fn FunctionNext(node: *mut FunctionScanState) -> *mut TupleTableSlot {
    let estate: *mut EState;
    let direction: ScanDirection;
    let scanslot: *mut TupleTableSlot;
    let mut alldone: bool;
    let oldpos: int64;
    let mut funcno: c_int;
    let mut att: c_int;

    /*
     * get information from the estate and scan state
     */
    estate = (*node).ss.ps.state;
    direction = (*estate).es_direction;
    scanslot = (*node).ss.ss_ScanTupleSlot;

    if (*node).simple {
        /*
         * Fast path for the trivial case: the function return type and scan
         * result type are the same, so we fetch the function result straight
         * into the scan result slot. No need to update ordinality or
         * rowcounts either.
         */
        let mut tstore: *mut Tuplestorestate = (*funcstates(node, 0)).tstore;

        /*
         * If first time through, read all tuples from function and put them
         * in a tuplestore. Subsequent calls just fetch tuples from
         * tuplestore.
         */
        if tstore.is_null() {
            tstore = ExecMakeTableFunctionResult(
                (*funcstates(node, 0)).setexpr,
                (*node).ss.ps.ps_ExprContext,
                (*node).argcontext,
                (*funcstates(node, 0)).tupdesc,
                ((*node).eflags & EXEC_FLAG_BACKWARD) != 0,
            );
            (*funcstates(node, 0)).tstore = tstore;

            /*
             * paranoia - cope if the function, which may have constructed the
             * tuplestore itself, didn't leave it pointing at the start. This
             * call is fast, so the overhead shouldn't be an issue.
             */
            tuplestore_rescan(tstore);
        }

        /*
         * Get the next tuple from tuplestore.
         */
        let _ = tuplestore_gettupleslot(tstore, ScanDirectionIsForward(direction), false, scanslot);
        return scanslot;
    }

    /*
     * Increment or decrement ordinal counter before checking for end-of-data,
     * so that we can move off either end of the result by 1 (and no more than
     * 1) without losing correct count.  See PortalRunSelect for why we can
     * assume that we won't be called repeatedly in the end-of-data state.
     */
    oldpos = (*node).ordinal;
    if ScanDirectionIsForward(direction) {
        (*node).ordinal = (*node).ordinal.wrapping_add(1);
    } else {
        (*node).ordinal = (*node).ordinal.wrapping_sub(1);
    }

    /*
     * Main loop over functions.
     *
     * We fetch the function results into func_slots (which match the function
     * return types), and then copy the values to scanslot (which matches the
     * scan result type), setting the ordinal column (if any) as well.
     */
    ExecClearTuple(scanslot);
    att = 0;
    alldone = true;
    funcno = 0;
    while funcno < (*node).nfuncs {
        let fs: *mut FunctionScanPerFuncState = funcstates(node, funcno);
        let mut i: c_int;

        /*
         * If first time through, read all tuples from function and put them
         * in a tuplestore. Subsequent calls just fetch tuples from
         * tuplestore.
         */
        if (*fs).tstore.is_null() {
            (*fs).tstore = ExecMakeTableFunctionResult(
                (*fs).setexpr,
                (*node).ss.ps.ps_ExprContext,
                (*node).argcontext,
                (*fs).tupdesc,
                ((*node).eflags & EXEC_FLAG_BACKWARD) != 0,
            );

            /*
             * paranoia - cope if the function, which may have constructed the
             * tuplestore itself, didn't leave it pointing at the start. This
             * call is fast, so the overhead shouldn't be an issue.
             */
            tuplestore_rescan((*fs).tstore);
        }

        /*
         * Get the next tuple from tuplestore.
         *
         * If we have a rowcount for the function, and we know the previous
         * read position was out of bounds, don't try the read. This allows
         * backward scan to work when there are mixed row counts present.
         */
        if (*fs).rowcount != -1 && (*fs).rowcount < oldpos {
            ExecClearTuple((*fs).func_slot);
        } else {
            let _ = tuplestore_gettupleslot(
                (*fs).tstore,
                ScanDirectionIsForward(direction),
                false,
                (*fs).func_slot,
            );
        }

        if TupIsNull((*fs).func_slot) {
            /*
             * If we ran out of data for this function in the forward
             * direction then we now know how many rows it returned. We need
             * to know this in order to handle backwards scans. The row count
             * we store is actually 1+ the actual number, because we have to
             * position the tuplestore 1 off its end sometimes.
             */
            if ScanDirectionIsForward(direction) && (*fs).rowcount == -1 {
                (*fs).rowcount = (*node).ordinal;
            }

            /*
             * populate the result cols with nulls
             */
            i = 0;
            while i < (*fs).colcount {
                *(*scanslot).tts_values.offset(att as isize) = 0 as Datum;
                *(*scanslot).tts_isnull.offset(att as isize) = true;
                att += 1;
                i += 1;
            }
        } else {
            /*
             * we have a result, so just copy it to the result cols.
             */
            slot_getallattrs((*fs).func_slot);

            i = 0;
            while i < (*fs).colcount {
                *(*scanslot).tts_values.offset(att as isize) =
                    *(*(*fs).func_slot).tts_values.offset(i as isize);
                *(*scanslot).tts_isnull.offset(att as isize) =
                    *(*(*fs).func_slot).tts_isnull.offset(i as isize);
                att += 1;
                i += 1;
            }

            /*
             * We're not done until every function result is exhausted; we pad
             * the shorter results with nulls until then.
             */
            alldone = false;
        }
        funcno += 1;
    }

    /*
     * ordinal col is always last, per spec.
     */
    if (*node).ordinality {
        *(*scanslot).tts_values.offset(att as isize) = Int64GetDatumFast((*node).ordinal);
        *(*scanslot).tts_isnull.offset(att as isize) = false;
    }

    /*
     * If alldone, we just return the previously-cleared scanslot.  Otherwise,
     * finish creating the virtual tuple.
     */
    if !alldone {
        ExecStoreVirtualTuple(scanslot);
    }

    scanslot
}

/*
 * FunctionRecheck -- access method routine to recheck a tuple in EvalPlanQual
 */
/* the C ABI because its address is passed as an ExecScanRecheckMtd */
#[allow(unused_variables)]
unsafe extern "C" fn FunctionRecheck(
    node: *mut FunctionScanState,
    slot: *mut TupleTableSlot,
) -> bool {
    /* nothing to check */
    true
}

/* ----------------------------------------------------------------
 *		ExecFunctionScan(node)
 *
 *		Scans the function sequentially and returns the next qualifying
 *		tuple.
 *		We call the ExecScan() routine and pass it the appropriate
 *		access method functions.
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn ExecFunctionScan(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut FunctionScanState =
        castNode::<FunctionScanState, _>(T_FunctionScanState, pstate);

    ExecScan(
        &raw mut (*node).ss,
        FunctionNext_mtd(),
        FunctionRecheck_mtd(),
    )
}

/* ----------------------------------------------------------------
 *		ExecInitFunctionScan
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitFunctionScan(
    node: *mut FunctionScan,
    estate: *mut EState,
    eflags: c_int,
) -> *mut FunctionScanState {
    pg_func!(ExecInitFunctionScan);
    let scanstate: *mut FunctionScanState;
    let nfuncs: c_int = list_length((*node).functions);
    let scan_tupdesc: TupleDesc;
    let mut i: c_int;
    let mut natts: c_int;
    let mut lc: *mut ListCell;

    /* check for unsupported flags */
    Assert!((eflags & EXEC_FLAG_MARK) == 0);

    /*
     * FunctionScan should not have any children.
     */
    Assert!(outerPlan(node).is_null());
    Assert!(innerPlan(node).is_null());

    /*
     * create new ScanState for node
     */
    scanstate = makeNode::<FunctionScanState>(T_FunctionScanState);
    (*scanstate).ss.ps.plan = node as *mut Plan;
    (*scanstate).ss.ps.state = estate;
    (*scanstate).ss.ps.ExecProcNode = Some(ExecFunctionScan);
    (*scanstate).eflags = eflags;

    /*
     * are we adding an ordinality column?
     */
    (*scanstate).ordinality = (*node).funcordinality;

    (*scanstate).nfuncs = nfuncs;
    #[allow(clippy::needless_bool_assign)] /* as the C has it */
    if nfuncs == 1 && !(*node).funcordinality {
        (*scanstate).simple = true;
    } else {
        (*scanstate).simple = false;
    }

    /*
     * Ordinal 0 represents the "before the first row" position.
     *
     * We need to track ordinal position even when not adding an ordinality
     * column to the result, in order to handle backwards scanning properly
     * with multiple functions with different result sizes. (We can't position
     * any individual function's tuplestore any more than 1 place beyond its
     * end, so when scanning backwards, we need to know when to start
     * including the function in the scan again.)
     */
    (*scanstate).ordinal = 0;

    /*
     * Miscellaneous initialization
     *
     * create expression context for node
     */
    ExecAssignExprContext(estate, &raw mut (*scanstate).ss.ps);

    (*scanstate).funcstates = palloc_array::<FunctionScanPerFuncState>(nfuncs as Size)
        as *mut pg_sys::FunctionScanPerFuncState;

    natts = 0;
    i = 0;
    foreach!(lc, (*node).functions, {
        let rtfunc: *mut RangeTblFunction = *lfirst(lc) as *mut RangeTblFunction;
        let funcexpr: *mut Node = (*rtfunc).funcexpr;
        let colcount: c_int = (*rtfunc).funccolcount;
        let fs: *mut FunctionScanPerFuncState = funcstates(scanstate, i);
        /* uninitialized in the C; every branch that reads it sets it first */
        let mut tupdesc: TupleDesc = null_mut();

        (*fs).setexpr = ExecInitTableFunctionResult(
            funcexpr as *mut Expr,
            (*scanstate).ss.ps.ps_ExprContext,
            &raw mut (*scanstate).ss.ps,
        );

        /*
         * Don't allocate the tuplestores; the actual calls to the functions
         * do that.  NULL means that we have not called the function yet (or
         * need to call it again after a rescan).
         */
        (*fs).tstore = null_mut();
        (*fs).rowcount = -1;

        /*
         * Now build a tupdesc showing the result type we expect from the
         * function.  If we have a coldeflist then that takes priority (note
         * the parser enforces that there is one if the function's nominal
         * output type is RECORD).  Otherwise use get_expr_result_type.
         *
         * Note that if the function returns a named composite type, that may
         * now contain more or different columns than it did when the plan was
         * made.  For both that and the RECORD case, we need to check tuple
         * compatibility.  ExecMakeTableFunctionResult handles some of this,
         * and CheckVarSlotCompatibility provides a backstop.
         */
        if (*rtfunc).funccolnames != NIL {
            tupdesc = BuildDescFromLists(
                (*rtfunc).funccolnames,
                (*rtfunc).funccoltypes,
                (*rtfunc).funccoltypmods,
                (*rtfunc).funccolcollations,
            );

            /*
             * For RECORD results, make sure a typmod has been assigned.  (The
             * function should do this for itself, but let's cover things in
             * case it doesn't.)
             */
            BlessTupleDesc(tupdesc);
        } else {
            let functypclass: TypeFuncClass;
            /* uninitialized in the C; get_expr_result_type always sets it */
            let mut funcrettype: Oid = InvalidOid;

            functypclass = get_expr_result_type(funcexpr, &raw mut funcrettype, &raw mut tupdesc);

            if functypclass == TYPEFUNC_COMPOSITE || functypclass == TYPEFUNC_COMPOSITE_DOMAIN {
                /* Composite data type, e.g. a table's row type */
                Assert!(!tupdesc.is_null());
                /* Must copy it out of typcache for safety */
                tupdesc = CreateTupleDescCopy(tupdesc);
            } else if functypclass == TYPEFUNC_SCALAR {
                /* Base data type, i.e. scalar */
                tupdesc = CreateTemplateTupleDesc(1);
                TupleDescInitEntry(
                    tupdesc,
                    1 as AttrNumber,
                    null_mut(), /* don't care about the name here */
                    funcrettype,
                    -1,
                    0,
                );
                TupleDescInitEntryCollation(tupdesc, 1 as AttrNumber, exprCollation(funcexpr));
                TupleDescFinalize(tupdesc);
            } else {
                /* crummy error message, but parser should have caught this */
                elog!(ERROR, "function in FROM has unsupported return type");
            }
        }

        (*fs).tupdesc = tupdesc;
        (*fs).colcount = colcount;

        /*
         * We only need separate slots for the function results if we are
         * doing ordinality or multiple functions; otherwise, we'll fetch
         * function results directly into the scan slot.
         */
        if !(*scanstate).simple {
            (*fs).func_slot =
                ExecInitExtraTupleSlot(estate, (*fs).tupdesc, &raw const TTSOpsMinimalTuple);
        } else {
            (*fs).func_slot = null_mut();
        }

        natts = natts.wrapping_add(colcount);
        i += 1;
    });

    /*
     * Create the combined TupleDesc
     *
     * If there is just one function without ordinality, the scan result
     * tupdesc is the same as the function result tupdesc --- except that we
     * may stuff new names into it below, so drop any rowtype label.
     */
    if (*scanstate).simple {
        scan_tupdesc = CreateTupleDescCopy((*funcstates(scanstate, 0)).tupdesc);
        (*scan_tupdesc).tdtypeid = RECORDOID as Oid;
        (*scan_tupdesc).tdtypmod = -1;
    } else {
        let mut attno: AttrNumber = 0;

        if (*node).funcordinality {
            natts += 1;
        }

        scan_tupdesc = CreateTemplateTupleDesc(natts);

        i = 0;
        while i < nfuncs {
            let tupdesc: TupleDesc = (*funcstates(scanstate, i)).tupdesc;
            let colcount: c_int = (*funcstates(scanstate, i)).colcount;
            let mut j: c_int;

            j = 1;
            while j <= colcount {
                attno += 1;
                TupleDescCopyEntry(scan_tupdesc, attno, tupdesc, j as AttrNumber);
                j += 1;
            }
            i += 1;
        }

        /* If doing ordinality, add a column of type "bigint" at the end */
        if (*node).funcordinality {
            attno += 1;
            TupleDescInitEntry(
                scan_tupdesc,
                attno,
                null_mut(), /* don't care about the name here */
                INT8OID as Oid,
                -1,
                0,
            );
        }

        TupleDescFinalize(scan_tupdesc);
        Assert!(attno as c_int == natts);
    }

    /*
     * Initialize scan slot and type.
     */
    ExecInitScanTupleSlot(
        estate,
        &raw mut (*scanstate).ss,
        scan_tupdesc,
        &raw const TTSOpsMinimalTuple,
        0,
    );

    /*
     * Initialize result slot, type and projection.
     */
    ExecInitResultTypeTL(&raw mut (*scanstate).ss.ps);
    ExecAssignScanProjectionInfo(&raw mut (*scanstate).ss);

    /*
     * initialize child expressions
     */
    (*scanstate).ss.ps.qual = ExecInitQual((*node).scan.plan.qual, scanstate as *mut PlanState);

    /*
     * Create a memory context that ExecMakeTableFunctionResult can use to
     * evaluate function arguments in.  We can't use the per-tuple context for
     * this because it gets reset too often; but we don't want to leak
     * evaluation results into the query-lifespan context either.  We just
     * need one context, because we evaluate each function separately.
     */
    (*scanstate).argcontext = AllocSetContextCreate(
        CurrentMemoryContext,
        c"Table function arguments",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    scanstate
}

/* ----------------------------------------------------------------
 *		ExecEndFunctionScan
 *
 *		frees any storage allocated through C routines.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndFunctionScan(node: *mut FunctionScanState) {
    let mut i: c_int;

    /*
     * Release slots and tuplestore resources
     */
    i = 0;
    while i < (*node).nfuncs {
        let fs: *mut FunctionScanPerFuncState = funcstates(node, i);

        if !(*fs).tstore.is_null() {
            tuplestore_end((*funcstates(node, i)).tstore);
            (*fs).tstore = null_mut();
        }
        i += 1;
    }
}

/* ----------------------------------------------------------------
 *		ExecReScanFunctionScan
 *
 *		Rescans the relation.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanFunctionScan(node: *mut FunctionScanState) {
    let scan: *mut FunctionScan = (*node).ss.ps.plan as *mut FunctionScan;
    let mut i: c_int;
    let chgparam: *mut Bitmapset = (*node).ss.ps.chgParam;

    if !(*node).ss.ps.ps_ResultTupleSlot.is_null() {
        ExecClearTuple((*node).ss.ps.ps_ResultTupleSlot);
    }
    i = 0;
    while i < (*node).nfuncs {
        let fs: *mut FunctionScanPerFuncState = funcstates(node, i);

        if !(*fs).func_slot.is_null() {
            ExecClearTuple((*fs).func_slot);
        }
        i += 1;
    }

    ExecScanReScan(&raw mut (*node).ss);

    /*
     * Here we have a choice whether to drop the tuplestores (and recompute
     * the function outputs) or just rescan them.  We must recompute if an
     * expression contains changed parameters, else we rescan.
     *
     * XXX maybe we should recompute if the function is volatile?  But in
     * general the executor doesn't conditionalize its actions on that.
     */
    if !chgparam.is_null() {
        let mut lc: *mut ListCell;

        i = 0;
        foreach!(lc, (*scan).functions, {
            let rtfunc: *mut RangeTblFunction = *lfirst(lc) as *mut RangeTblFunction;

            if bms_overlap(chgparam, (*rtfunc).funcparams) {
                if !(*funcstates(node, i)).tstore.is_null() {
                    tuplestore_end((*funcstates(node, i)).tstore);
                    (*funcstates(node, i)).tstore = null_mut();
                }
                (*funcstates(node, i)).rowcount = -1;
            }
            i += 1;
        });
    }

    /* Reset ordinality counter */
    (*node).ordinal = 0;

    /* Make sure we rewind any remaining tuplestores */
    i = 0;
    while i < (*node).nfuncs {
        if !(*funcstates(node, i)).tstore.is_null() {
            tuplestore_rescan((*funcstates(node, i)).tstore);
        }
        i += 1;
    }
}
