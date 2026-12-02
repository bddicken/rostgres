/*-------------------------------------------------------------------------
 *
 * nodeBitmapOr.rs
 *	  routines to handle BitmapOr nodes.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeBitmapOr.rs
 *
 * Ported from nodeBitmapOr.c.
 *
 *-------------------------------------------------------------------------
 */
/*
 * INTERFACE ROUTINES
 *		ExecInitBitmapOr	- initialize the BitmapOr node
 *		MultiExecBitmapOr	- retrieve the result bitmap from the node
 *		ExecEndBitmapOr		- shut down the BitmapOr node
 *		ExecReScanBitmapOr	- rescan the BitmapOr node
 *
 *	 NOTES
 *		BitmapOr nodes don't make use of their left and right
 *		subtrees, rather they maintain a list of subplans,
 *		much like Append nodes.  The logic is much simpler than
 *		Append, however, since we needn't cope with forward/backward
 *		execution.
 */
#![allow(non_snake_case)]

use core::ffi::c_int;
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ExecInitBitmapOr(_, _, _));
pg_check_decl!(MultiExecBitmapOr(_));
pg_check_decl!(ExecEndBitmapOr(_));
pg_check_decl!(ExecReScanBitmapOr(_));

/* ----------------------------------------------------------------
 *		ExecBitmapOr
 *
 *		stub for pro forma compliance
 * ----------------------------------------------------------------
 */
#[allow(unused_variables, unreachable_code)]
unsafe extern "C" fn ExecBitmapOr(pstate: *mut PlanState) -> *mut TupleTableSlot {
    pg_func!(ExecBitmapOr);
    elog!(
        ERROR,
        "BitmapOr node does not support ExecProcNode call convention"
    );
    null_mut()
}

/* ----------------------------------------------------------------
 *		ExecInitBitmapOr
 *
 *		Begin all of the subscans of the BitmapOr node.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitBitmapOr(
    node: *mut BitmapOr,
    estate: *mut EState,
    eflags: c_int,
) -> *mut BitmapOrState {
    let bitmaporstate: *mut BitmapOrState = makeNode::<BitmapOrState>(T_BitmapOrState);
    let bitmapplanstates: *mut *mut PlanState;
    let nplans: c_int;
    let mut i: c_int;
    let mut l: *mut ListCell;
    let mut initNode: *mut Plan;

    /* check for unsupported flags */
    Assert!((eflags & (EXEC_FLAG_BACKWARD | EXEC_FLAG_MARK)) == 0);

    /*
     * Set up empty vector of subplan states
     */
    nplans = list_length((*node).bitmapplans);

    bitmapplanstates =
        palloc0((nplans as usize).wrapping_mul(size_of::<*mut PlanState>())) as *mut *mut PlanState;

    /*
     * create new BitmapOrState for our BitmapOr node
     */
    (*bitmaporstate).ps.plan = node as *mut Plan;
    (*bitmaporstate).ps.state = estate;
    (*bitmaporstate).ps.ExecProcNode = Some(ExecBitmapOr);
    (*bitmaporstate).bitmapplans = bitmapplanstates;
    (*bitmaporstate).nplans = nplans;

    /*
     * call ExecInitNode on each of the plans to be executed and save the
     * results into the array "bitmapplanstates".
     */
    i = 0;
    foreach!(l, (*node).bitmapplans, {
        initNode = *lfirst(l) as *mut Plan;
        *bitmapplanstates.offset(i as isize) = ExecInitNode(initNode, estate, eflags);
        i += 1;
    });

    /*
     * Miscellaneous initialization
     *
     * BitmapOr plans don't have expression contexts because they never call
     * ExecQual or ExecProject.  They don't need any tuple slots either.
     */

    bitmaporstate
}

/* ----------------------------------------------------------------
 *	   MultiExecBitmapOr
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MultiExecBitmapOr(node: *mut BitmapOrState) -> *mut Node {
    pg_func!(MultiExecBitmapOr);
    let bitmapplans: *mut *mut PlanState;
    let nplans: c_int;
    let mut i: c_int;
    let mut result: *mut TIDBitmap = null_mut();

    /* must provide our own instrumentation support */
    if !(*node).ps.instrument.is_null() {
        InstrStartNode((*node).ps.instrument);
    }

    /*
     * get information from the node
     */
    bitmapplans = (*node).bitmapplans;
    nplans = (*node).nplans;

    /*
     * Scan all the subplans and OR their result bitmaps
     */
    i = 0;
    while i < nplans {
        let subnode: *mut PlanState = *bitmapplans.offset(i as isize);
        let subresult: *mut TIDBitmap;

        /*
         * We can special-case BitmapIndexScan children to avoid an explicit
         * tbm_union step for each child: just pass down the current result
         * bitmap and let the child OR directly into it.
         */
        if IsA(subnode, T_BitmapIndexScanState) {
            if result.is_null() {
                /* first subplan */
                /* XXX should we use less than work_mem for this? */
                result = tbm_create(
                    (work_mem as Size).wrapping_mul(1024 as Size),
                    if (*((*node).ps.plan as *mut BitmapOr)).isshared {
                        (*(*node).ps.state).es_query_dsa
                    } else {
                        null_mut()
                    },
                );
            }

            (*(subnode as *mut BitmapIndexScanState)).biss_result = result;

            subresult = MultiExecProcNode(subnode) as *mut TIDBitmap;

            if subresult != result {
                elog!(ERROR, "unrecognized result from subplan");
            }
        } else {
            /* standard implementation */
            subresult = MultiExecProcNode(subnode) as *mut TIDBitmap;

            if subresult.is_null() || !IsA(subresult, T_TIDBitmap) {
                elog!(ERROR, "unrecognized result from subplan");
            }

            if result.is_null() {
                result = subresult; /* first subplan */
            } else {
                tbm_union(result, subresult);
                tbm_free(subresult);
            }
        }
        i += 1;
    }

    /* We could return an empty result set here? */
    if result.is_null() {
        elog!(ERROR, "BitmapOr doesn't support zero inputs");
    }

    /* must provide our own instrumentation support */
    if !(*node).ps.instrument.is_null() {
        InstrStopNode((*node).ps.instrument, 0 as f64 /* XXX */);
    }

    result as *mut Node
}

/* ----------------------------------------------------------------
 *		ExecEndBitmapOr
 *
 *		Shuts down the subscans of the BitmapOr node.
 *
 *		Returns nothing of interest.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndBitmapOr(node: *mut BitmapOrState) {
    let bitmapplans: *mut *mut PlanState;
    let nplans: c_int;
    let mut i: c_int;

    /*
     * get information from the node
     */
    bitmapplans = (*node).bitmapplans;
    nplans = (*node).nplans;

    /*
     * shut down each of the subscans (that we've initialized)
     */
    i = 0;
    while i < nplans {
        if !(*bitmapplans.offset(i as isize)).is_null() {
            ExecEndNode(*bitmapplans.offset(i as isize));
        }
        i += 1;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanBitmapOr(node: *mut BitmapOrState) {
    let mut i: c_int;

    i = 0;
    while i < (*node).nplans {
        let subnode: *mut PlanState = *(*node).bitmapplans.offset(i as isize);

        /*
         * ExecReScan doesn't know about my subplans, so I have to do
         * changed-parameter signaling myself.
         */
        if !(*node).ps.chgParam.is_null() {
            UpdateChangedParamSet(subnode, (*node).ps.chgParam);
        }

        /*
         * If chgParam of subnode is not null then plan will be re-scanned by
         * first ExecProcNode.
         */
        if (*subnode).chgParam.is_null() {
            ExecReScan(subnode);
        }
        i += 1;
    }
}
